//! A generated list in the inspector (one filled from Linear, say): how many
//! items it has, how its last refresh went, and Refresh. Its settings are in
//! Setup (`crate::task_setup`). The refresh runs in `tod-agentd`
//! (`tod_core::generator_refresh`), so it goes on when the window closes.

use super::{SavedCollection, Slot, control, draft::{self, Pending}, inspect_more};
use chrono::{Datelike, TimeZone};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tod_core::generated_list::Shown;
use uuid::Uuid;
use zgx::{compose::prelude::*, reactive::Signal, theme::tok};

/// How the section and the palette reach the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    /// None on an item that is neither a generated list nor a ticket to accept.
    pub load: Rc<dyn Fn(Uuid) -> Pending<Option<Shown>>>,
    /// Start refreshing the list an item is, or is in, and say what was started.
    pub refresh: Rc<dyn Fn(Uuid) -> Pending<String>>,
}

type Read = Result<Option<Shown>, String>;
pub(super) type Hook = RefCell<Option<Rc<Shared>>>;

struct Entry {
    /// The data change it was read after.
    asked: u64,
    got: Option<Read>,
}

pub(crate) struct Shared {
    ops: Ops,
    entries: RefCell<BTreeMap<Uuid, Entry>>,
    /// Bumped when a reading arrives.
    arrived: Signal<u64>,
    /// The item whose refresh is being asked for.
    asking: Signal<Option<Uuid>>,
    /// Why the last refresh asked for on an item was not started.
    refused: Signal<Option<(Uuid, String)>>,
}

impl Shared {
    pub(super) fn new(saved: &SavedCollection, ops: Ops) -> Rc<Self> {
        let runtime = &saved.runtime;
        Rc::new(Self {
            ops,
            entries: Default::default(),
            arrived: runtime.signal(0),
            asking: runtime.signal(None),
            refused: runtime.signal(None),
        })
    }

    /// What `node` is (reactive), read again after every data change; the last
    /// reading stays while the next one is on its way.
    fn read(self: &Rc<Self>, saved: &SavedCollection, node: Uuid) -> Read {
        self.arrived.get();
        let turn = saved.extras.refreshed.get();
        let due = self.entries.borrow().get(&node).is_none_or(|entry| entry.asked != turn);
        if due {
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
    fn keep(&self, node: Uuid, turn: u64, read: Read) -> bool {
        match self.entries.borrow_mut().get_mut(&node) {
            Some(entry) if entry.asked == turn => {
                entry.got = Some(read);
                true
            }
            _ => false,
        }
    }

    /// Refresh the list `node` is, or is in. `told` hears how asking went;
    /// asking again before that is not a second refresh.
    pub(super) fn refresh(self: &Rc<Self>, saved: &SavedCollection, node: Uuid, told: impl FnOnce(Result<String, String>) + 'static) {
        if self.asking.with_untracked(Option::is_some) {
            return;
        }
        self.asking.set(Some(node));
        self.refused.set(None);
        let shared = self.clone();
        let done = move |result: Result<String, String>| {
            shared.asking.set(None);
            if let Err(why) = &result {
                shared.refused.set(Some((node, why.clone())));
            }
            told(result);
        };
        match draft::now((self.ops.refresh)(node)) {
            Ok(result) => done(result),
            Err(pending) => saved.tasks.spawn(async move { done(pending.await) }),
        }
    }
}

/// `Nov 2, 14:05`, with the year when it is not this one. Never relative: the
/// words stay on screen for as long as the item does.
fn clock(at_ms: i64) -> Option<String> {
    let at = chrono::Local.timestamp_millis_opt(at_ms).single()?;
    let this_year = at.year() == chrono::Local::now().year();
    Some(at.format(if this_year { "%b %-d, %H:%M" } else { "%b %-d %Y, %H:%M" }).to_string())
}

/// The inspector's section: a generated list, or a ticket in one that can be
/// accepted; nothing at all on any other item.
pub(super) fn section(slot: Slot, saved: &Rc<SavedCollection>, item: &super::model::Item) -> View {
    let ticket = item.clone();
    let (Ok(node), Some(shared)) = (item.id.parse::<Uuid>(), saved.generated.borrow().clone()) else {
        return column();
    };
    let (reads, data, saved) = (shared.clone(), saved.clone(), saved.clone());
    switch_or_none(
        move || reads.read(&data, node),
        move |read, _| {
            let out = column().w_full().gap(6.).id(slot.id("generated")).child(inspect_more::label("Generated list"));
            let list = match read {
                Ok(shown) => match shown? {
                    Shown::List(list) => list,
                    Shown::Ticket { into } => {
                        let (saved, ticket) = (saved.clone(), ticket.clone());
                        return Some(
                            out.child(crate::form::says(slot.id("generated-status"), format!("Accept copies this ticket into {into}."))).child(
                                row().child(control("Accept").id(slot.id("generated-accept")).on_click(move || {
                                    saved.edit_outline(super::outline_edit::Edit::Accept, Some(ticket.clone()));
                                })),
                            ),
                        );
                    }
                },
                Err(error) => return Some(out.child(crate::form::says(slot.id("generated-error"), error).text_color(tok::DANGER))),
            };
            let when = list.at.and_then(clock);
            let mut out = out.child(crate::form::says(slot.id("generated-status"), list.words(when.as_deref())));
            if let Some(failure) = list.failure(when.as_deref()) {
                out = out.child(crate::form::says(slot.id("generated-error"), failure).text_color(tok::DANGER));
            }
            if list.source.is_some() {
                let (asking, press, saved, running) = (shared.asking.clone(), shared.clone(), saved.clone(), list.running());
                out = out.child(
                    row().child(
                        control(if running { "Refreshing…" } else { "Refresh" })
                            .id(slot.id("generated-refresh"))
                            .accessible_label("Fetch this list's items again".to_string())
                            .disabled_when(move || running || asking.with(Option::is_some))
                            .on_click(move || press.refresh(&saved, node, |_| {})),
                    ),
                );
            }
            let (refused, id) = (shared.refused.clone(), slot.id("generated-refused"));
            Some(out.child(switch_or_none(
                move || refused.with(|refused| refused.as_ref().filter(|(of, _)| *of == node).map(|(_, why)| why.clone())),
                move |why, _| why.map(|why| crate::form::says(id.clone(), why).text_color(tok::DANGER)),
            )))
        },
    )
}
