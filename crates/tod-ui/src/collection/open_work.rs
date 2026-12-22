//! Opening a task's work from the inspector: a shell, its files in Zed, its
//! agent session in a terminal, and the code a `path:line` in the text names
//! (`tod_core::open_work`, which has the words too). Each step it takes shows
//! under the buttons and as a toast, since the reference may be in another
//! panel; a failure stays under the buttons, to read and copy.

use super::{SavedCollection, Slot, control, draft::{self, Pending}};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tod_core::open_work::{Failure, Open};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use uuid::Uuid;
use zgx::{compose::prelude::*, reactive::Signal, theme::tok};

/// Opens it off the UI thread, sending each step's words; the answer is what
/// to say, or why it did not open.
pub(crate) type Opens = Rc<dyn Fn(Open, UnboundedSender<String>) -> Pending<Result<String, Failure>>>;

/// What the last thing opened for a task came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    Step(String),
    Opened(String),
    Failed(Failure),
}

pub(crate) struct Shared {
    opens: Opens,
    toast: Rc<dyn Fn(String)>,
    /// What is being opened now, so a second click does not open it twice.
    busy: Signal<Vec<Open>>,
    /// The last word on each task.
    said: Signal<BTreeMap<Uuid, Said>>,
}

impl Shared {
    pub(super) fn new(saved: &SavedCollection, opens: Opens, toast: Rc<dyn Fn(String)>) -> Rc<Self> {
        Rc::new(Self { opens, toast, busy: saved.runtime.signal(Vec::new()), said: saved.runtime.signal(BTreeMap::new()) })
    }

    fn say(&self, node: Uuid, said: Said) {
        self.said.update(|all| {
            all.insert(node, said);
        });
    }

    /// Open `what` for `node`.
    pub(super) fn open(self: &Rc<Self>, saved: &SavedCollection, node: Uuid, what: Open) {
        if self.busy.with_untracked(|busy| busy.contains(&what)) {
            return;
        }
        self.busy.update(|busy| busy.push(what.clone()));
        self.say(node, Said::Step(what.starting().into()));
        (self.toast)(what.starting().into());
        let (steps, mut told) = unbounded_channel();
        let mut opening = match draft::now((self.opens)(what.clone(), steps)) {
            Ok(result) => return self.done(node, &what, result),
            Err(pending) => pending,
        };
        let shared = self.clone();
        saved.tasks.spawn(async move {
            // Each step until the worker is done; the answer is always the last word.
            let result = loop {
                tokio::select! {
                    biased;
                    result = &mut opening => break result,
                    Some(step) = told.recv() => shared.say(node, Said::Step(step)),
                }
            };
            shared.done(node, &what, result);
        });
    }

    fn done(&self, node: Uuid, what: &Open, result: Result<Result<String, Failure>, String>) {
        self.busy.update(|busy| busy.retain(|one| one != what));
        let result = result.unwrap_or_else(|message| Err(Failure { message, no_sshd: None }));
        (self.toast)(match &result {
            Ok(opened) => opened.clone(),
            Err(failure) => failure.message.clone(),
        });
        self.say(node, result.map_or_else(Said::Failed, Said::Opened));
    }
}

impl SavedCollection {
    /// What opens the code named in the text about `item`: none where nothing
    /// can (no data root).
    pub(super) fn opener(self: &Rc<Self>, item: &str) -> Option<crate::markdown::Opener> {
        let node = item.parse::<Uuid>().ok()?;
        let shared = self.open_work.borrow().clone()?;
        let saved = self.clone();
        Some(Rc::new(move |target: &str| shared.open(&saved, node, Open::Code { node: Some(node), target: target.into() })))
    }
}

/// The inspector's buttons, and what the last one came to.
pub(super) fn section(slot: Slot, saved: &Rc<SavedCollection>, item: &str) -> View {
    let (Ok(node), Some(shared)) = (item.parse::<Uuid>(), saved.open_work.borrow().clone()) else {
        return column();
    };
    let button = |name: &'static str, part: &str, what: Open| {
        let (shared, saved, busy, same) = (shared.clone(), saved.clone(), shared.busy.clone(), what.clone());
        control(name)
            .id(slot.id(part))
            .disabled_when(move || busy.with(|busy| busy.contains(&same)))
            .on_click(move || shared.open(&saved, node, what.clone()))
    };
    column()
        .w_full()
        .gap(6.)
        .mt(12.)
        .child(
            row()
                .gap(6.)
                .flex_wrap()
                .child(button("Open a shell", "open-shell", Open::Shell(node)))
                .child(button("Open in Zed", "open-editor", Open::Editor(node)))
                .child(button("Continue in a terminal", "open-session", Open::Session(node))),
        )
        .child(outcome(slot, saved, item))
}

/// The last word on what was opened for `item`, where it was asked for.
pub(super) fn outcome(slot: Slot, saved: &Rc<SavedCollection>, item: &str) -> View {
    let (Ok(node), Some(shared)) = (item.parse::<Uuid>(), saved.open_work.borrow().clone()) else {
        return column();
    };
    let (said, saved) = (shared.said.clone(), saved.clone());
    switch_or_none(
        move || said.with(|all| all.get(&node).cloned()),
        move |said, _| {
            let id = slot.id("open-said");
            Some(match said? {
                Said::Step(words) | Said::Opened(words) => crate::form::says(id, words),
                Said::Failed(failure) => {
                    let mut out = column().w_full().gap(6.).child(crate::form::says(id, failure.message).text_color(tok::DANGER));
                    if let Some(container) = failure.no_sshd {
                        let (shared, saved) = (shared.clone(), saved.clone());
                        out = out.child(
                            row().child(
                                control("Install OpenSSH in the container")
                                    .id(slot.id("open-install-sshd"))
                                    .on_click(move || shared.open(&saved, node, Open::InstallSshd(container.clone()))),
                            ),
                        );
                    }
                    out
                }
            })
        },
    )
}

/// Where the hook for it is kept.
pub(super) type Hook = RefCell<Option<Rc<Shared>>>;
