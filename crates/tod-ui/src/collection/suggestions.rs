//! A task's suggestions in the inspector: out-of-scope work, most often a
//! follow-up ticket, that the user takes up or not. Accept creates the ticket
//! exactly as written and Dismiss records the decline
//! (`tod_core::suggestions`). A suggestion is never a request: it is shown in
//! any state, done included, and nothing here says a task waits on the user.

use super::{SavedCollection, Slot, control, draft::{self, Pending}, inspect_more};
use std::{cell::RefCell, collections::{BTreeMap, BTreeSet}, rc::Rc};
use tod_store::suggestions::{STATUS_ACCEPTED, Suggestion};
use uuid::Uuid;
use zgx::{compose::prelude::*, reactive::Signal, theme::tok};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Accept,
    Dismiss,
}

/// How the section reaches the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    /// A task's suggestions, oldest first.
    pub load: Rc<dyn Fn(Uuid) -> Pending<Vec<Suggestion>>>,
    pub act: Rc<dyn Fn(Uuid, Act) -> Pending<()>>,
}

type Read = Result<Vec<Suggestion>, String>;

/// Which reading of a task is wanted: the data changes announced, and the
/// changes made here.
type Turn = (u64, u64);

struct Entry {
    asked: Turn,
    got: Option<Read>,
}

pub(crate) struct Shared {
    ops: Ops,
    entries: RefCell<BTreeMap<Uuid, Entry>>,
    /// Bumped when a reading arrives.
    arrived: Signal<u64>,
    /// Bumped when something here changed a suggestion.
    changed: Signal<u64>,
    /// The suggestions being accepted or dismissed.
    busy: Signal<BTreeSet<Uuid>>,
    errors: Signal<BTreeMap<Uuid, String>>,
}

impl Shared {
    pub(super) fn new(saved: &SavedCollection, ops: Ops) -> Rc<Self> {
        let runtime = &saved.runtime;
        Rc::new(Self {
            ops,
            entries: Default::default(),
            arrived: runtime.signal(0),
            changed: runtime.signal(0),
            busy: runtime.signal(BTreeSet::new()),
            errors: runtime.signal(BTreeMap::new()),
        })
    }

    /// `node`'s suggestions (reactive), read again after every data change; the
    /// last reading stays while the next one is on its way.
    fn read(self: &Rc<Self>, saved: &SavedCollection, node: Uuid) -> Read {
        self.arrived.get();
        let turn = (saved.extras.refreshed.get(), self.changed.get());
        let due = self.entries.borrow().get(&node).is_none_or(|entry| entry.asked != turn);
        if due {
            let kept = self.entries.borrow_mut().remove(&node).and_then(|entry| entry.got);
            self.entries.borrow_mut().insert(node, Entry { asked: turn, got: kept });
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
        self.entries.borrow().get(&node).and_then(|entry| entry.got.clone()).unwrap_or_else(|| Ok(Vec::new()))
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

    fn act(self: &Rc<Self>, saved: &SavedCollection, id: Uuid, act: Act) {
        if self.busy.with_untracked(|busy| busy.contains(&id)) {
            return;
        }
        self.busy.update(|busy| {
            busy.insert(id);
        });
        self.errors.update(|errors| {
            errors.remove(&id);
        });
        match draft::now((self.ops.act)(id, act)) {
            Ok(result) => self.done(id, result),
            Err(pending) => {
                let shared = self.clone();
                saved.tasks.spawn(async move {
                    let result = pending.await;
                    shared.done(id, result);
                });
            }
        }
    }

    fn done(&self, id: Uuid, result: Result<(), String>) {
        self.busy.update(|busy| {
            busy.remove(&id);
        });
        if let Err(error) = result {
            self.errors.update(|errors| {
                errors.insert(id, error);
            });
        }
        self.changed.update(|n| *n += 1);
    }
}

fn heading(suggestions: &[Suggestion]) -> &'static str {
    if suggestions.iter().any(Suggestion::is_open) {
        "Suggestions: out of scope, take them up or not"
    } else {
        "Suggestions"
    }
}

/// A decided suggestion, in a line.
fn decided(suggestion: &Suggestion) -> String {
    match suggestion.status.as_str() {
        STATUS_ACCEPTED if suggestion.result_id.is_empty() => format!("Accepted: {}", suggestion.title),
        STATUS_ACCEPTED => format!("Accepted as {}: {}", suggestion.result_id, suggestion.title),
        _ => format!("Dismissed: {}", suggestion.title),
    }
}

/// Why no duplicates are named, when the tracker was not searched.
fn unsearched(suggestion: &Suggestion) -> Option<String> {
    (suggestion.duplicates_checked_at.is_none() && !suggestion.duplicates_note.trim().is_empty())
        .then(|| suggestion.duplicates_note.trim().to_string())
}

fn note(id: String, words: String) -> View {
    crate::form::says(id, words).text_color(tok::TEXT_TERTIARY)
}

/// `words`, with `linked` in them opening `url` when there is one.
fn with_link(id: String, before: &str, linked: &str, after: &str, url: &str) -> View {
    let mut link = text_span(linked.to_string()).text_size(crate::theme::TEXT_SM);
    if !url.is_empty() {
        link = link.text_color(tok::ACCENT).href(url.to_string());
    }
    rich_text()
        .id(id)
        .selectable(true)
        .w_full()
        .min_w(0.)
        .text_wrap(true)
        .text_color(tok::TEXT_SECONDARY)
        .children([
            text_span(before.to_string()).text_size(crate::theme::TEXT_SM),
            link,
            text_span(after.to_string()).text_size(crate::theme::TEXT_SM),
        ])
        .into()
}

/// The inspector's section: nothing at all on a task that has none.
pub(super) fn section(slot: Slot, saved: &Rc<SavedCollection>, item: &str) -> View {
    let (Ok(node), Some(shared)) = (item.parse::<Uuid>(), saved.suggestions.borrow().clone()) else {
        return column();
    };
    let (reads, saved, item) = (shared.clone(), saved.clone(), item.to_string());
    let data = saved.clone();
    switch_or_none(
        move || reads.read(&data, node),
        move |read, _| {
            let mut out = column().w_full().gap(6.).id(slot.id("suggestions"));
            let suggestions = match read {
                Ok(read) if read.is_empty() => return None,
                Ok(read) => read,
                Err(error) => {
                    return Some(
                        out.child(inspect_more::label("Suggestions"))
                            .child(crate::form::says(slot.id("suggestions-error"), error).text_color(tok::DANGER)),
                    );
                }
            };
            out = out.child(inspect_more::label(heading(&suggestions)));
            for suggestion in &suggestions {
                out = out.child(one(slot, &saved, &shared, &item, suggestion));
            }
            Some(out)
        },
    )
}

fn one(slot: Slot, saved: &Rc<SavedCollection>, shared: &Rc<Shared>, item: &str, suggestion: &Suggestion) -> View {
    let key = suggestion.id;
    let id = |part: &str| slot.id(&format!("suggestion-{key}-{part}"));
    if !suggestion.is_open() {
        let words = decided(suggestion);
        if suggestion.result_url.is_empty() || suggestion.result_id.is_empty() {
            return note(id("decided"), words);
        }
        return with_link(id("decided"), "Accepted as ", &suggestion.result_id, &format!(": {}", suggestion.title), &suggestion.result_url)
            .text_color(tok::TEXT_TERTIARY);
    }
    let mut card = column()
        .id(id("card"))
        .w_full()
        .gap(6.)
        .p(10.)
        .rounded(crate::theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .child(crate::links::text(suggestion.title.clone()).id(id("title")).selectable(true).w_full().text_wrap(true).text_size(crate::theme::TEXT_SM).font_weight(500));
    if !suggestion.body.trim().is_empty() {
        card = card.child(
            crate::markdown::linked(&suggestion.body, &id("body"), crate::theme::TEXT_SM, 400, saved.opener(item))
                .text_color(tok::TEXT_SECONDARY),
        );
    }
    if !suggestion.duplicates.is_empty() {
        let mut found = column().w_full().gap(2.).child(note(id("duplicates"), "Possible duplicates".into()));
        for (n, duplicate) in suggestion.duplicates.iter().enumerate() {
            let after = format!(" looks like this: {}", duplicate.title);
            found = found.child(with_link(id(&format!("duplicate-{n}")), "", &duplicate.id, &after, &duplicate.url));
        }
        card = card.child(found);
    }
    if let Some(why) = unsearched(suggestion) {
        card = card.child(note(id("unsearched"), why));
    }
    let button = |name: &'static str, part: &str, act: Act| {
        let (shared, saved, busy) = (shared.clone(), saved.clone(), shared.busy.clone());
        control(name)
            .id(id(part))
            .accessible_label(format!("{name} the suggestion {}", suggestion.title))
            .disabled_when(move || busy.with(|busy| busy.contains(&key)))
            .on_click(move || shared.act(&saved, key, act))
    };
    let (busy, errors, error_id, busy_id) = (shared.busy.clone(), shared.errors.clone(), id("error"), id("busy"));
    card.child(
        row()
            .gap(6.)
            .items_center()
            .child(button("Accept", "accept", Act::Accept))
            .child(button("Dismiss", "dismiss", Act::Dismiss))
            .child(switch_or_none(
                move || busy.with(|busy| busy.contains(&key)),
                move |working, _| {
                    working.then(|| text("Working…").id(busy_id.clone()).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                },
            )),
    )
    .child(switch_or_none(
        move || errors.with(|errors| errors.get(&key).cloned()),
        move |error, _| error.map(|error| crate::form::says(error_id.clone(), error).text_color(tok::DANGER)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::suggestions::{Duplicate, FILED_BY_AGENT, KIND_FOLLOW_UP_TICKET, STATUS_DISMISSED, STATUS_OPEN};

    fn suggestion(status: &str) -> Suggestion {
        Suggestion {
            id: Uuid::new_v4(),
            node_id: Uuid::new_v4(),
            kind: KIND_FOLLOW_UP_TICKET.into(),
            title: "Tidy up".into(),
            body: String::new(),
            duplicates: vec![Duplicate { id: "ENG-1".into(), title: "Tidy".into(), url: String::new() }],
            duplicates_checked_at: None,
            duplicates_note: String::new(),
            status: status.into(),
            conversation_id: None,
            filed_by: FILED_BY_AGENT.into(),
            result_id: String::new(),
            result_url: String::new(),
            created_at: 1,
            updated_at: 1,
            resolved_at: None,
            resolved_by: None,
        }
    }

    #[test]
    fn the_words_say_what_is_open_and_what_was_decided() {
        let (open, dismissed, mut accepted) = (suggestion(STATUS_OPEN), suggestion(STATUS_DISMISSED), suggestion(STATUS_ACCEPTED));
        assert_eq!(heading(&[dismissed.clone(), open]), "Suggestions: out of scope, take them up or not");
        assert_eq!(heading(std::slice::from_ref(&dismissed)), "Suggestions");
        assert_eq!(decided(&dismissed), "Dismissed: Tidy up");
        assert_eq!(decided(&accepted), "Accepted: Tidy up");
        accepted.result_id = "ENG-2".into();
        assert_eq!(decided(&accepted), "Accepted as ENG-2: Tidy up");
    }

    #[test]
    fn an_unsearched_tracker_is_said_only_when_it_was_not_searched() {
        let mut one = suggestion(STATUS_OPEN);
        assert_eq!(unsearched(&one), None);
        one.duplicates_note = "Linear is not set up.".into();
        assert_eq!(unsearched(&one).as_deref(), Some("Linear is not set up."));
        one.duplicates_checked_at = Some(1);
        assert_eq!(unsearched(&one), None);
    }
}
