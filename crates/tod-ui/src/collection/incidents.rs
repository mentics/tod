//! Open incidents in the app (`doc/redesign/status-bar.md`, REQ-INCIDENT-01):
//! the status bar's count, the panel it opens, and the line in a parked task's
//! inspector. What an incident says is `tod_core::incident::board`'s; this
//! shows it and asks for Dismiss, through [`Ops`], off the UI thread. It is
//! read again on every data change.

use super::{SavedCollection, Slot, draft::{self, Pending}, inspect_more};
use std::{cell::{Cell, RefCell}, collections::{BTreeMap, BTreeSet}, rc::Rc, time::Duration};
use tod_core::incident::board::Open;
use uuid::Uuid;
use zgx::{compose::prelude::*, reactive::Signal, theme::tok};

/// How often "Tried again in 2m" is worked out again.
const TICK: Duration = Duration::from_secs(15);

/// How the panel reaches the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    pub load: Rc<dyn Fn() -> Pending<Vec<Open>>>,
    pub dismiss: Rc<dyn Fn(Uuid) -> Pending<()>>,
}

type Read = Option<Result<Vec<Open>, String>>;

#[derive(Clone)]
pub(crate) struct Shared {
    read: Signal<Read>,
    busy: Signal<BTreeSet<Uuid>>,
    errors: Signal<BTreeMap<Uuid, String>>,
    now: Signal<i64>,
    /// Counts the readings, so a slow one never replaces a later one.
    turn: Rc<Cell<u64>>,
    ops: Ops,
    /// Shows a task.
    show: Rc<dyn Fn(String)>,
    /// Opens the panel.
    open: Rc<dyn Fn()>,
    saved: Rc<SavedCollection>,
    watch: Rc<RefCell<Option<zgx::reactive::Effect>>>,
}

fn wall_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The status bar's words; nothing while no incident is open. A failed reading
/// is said there, so that it is not taken for "none".
fn count_label(read: &Read) -> Option<String> {
    match read.as_ref()? {
        Ok(open) if open.is_empty() => None,
        Ok(open) if open.len() == 1 => Some("1 incident".into()),
        Ok(open) => Some(format!("{} incidents", open.len())),
        Err(_) => Some("Incidents not read".into()),
    }
}

/// When it began, and what is being done about it.
fn standing(open: &Open, now: i64) -> String {
    let mut words = format!("Since {}", ago(open.first_seen, now));
    if open.last_seen > open.first_seen {
        words += &format!(", last seen {}", ago(open.last_seen, now));
    }
    if open.investigating {
        words += ". An agent is looking into it";
    }
    words
}

fn ago(at: i64, now: i64) -> String {
    match inspect_more::ago(at, now).as_str() {
        "now" => "just now".into(),
        some => format!("{some} ago"),
    }
}

impl Shared {
    pub(super) fn new(saved: Rc<SavedCollection>, ops: Ops, show: Rc<dyn Fn(String)>, open: Rc<dyn Fn()>) -> Self {
        let runtime = saved.runtime.clone();
        let shared = Self {
            read: runtime.signal(None),
            busy: runtime.signal(BTreeSet::new()),
            errors: runtime.signal(BTreeMap::new()),
            now: runtime.signal(wall_ms()),
            turn: Default::default(),
            ops,
            show,
            open,
            saved,
            watch: Default::default(),
        };
        let (reads, refreshed) = (shared.clone(), shared.saved.extras.refreshed.clone());
        *shared.watch.borrow_mut() = Some(runtime.effect(move || {
            refreshed.get();
            reads.reload();
        }));
        let (now, read) = (shared.now.clone(), shared.read.clone());
        shared.saved.tasks.spawn(async move {
            loop {
                zgx::timer::sleep(TICK).await;
                if read.with(|read| matches!(read, Some(Ok(open)) if !open.is_empty())) {
                    now.set(wall_ms());
                }
            }
        });
        shared
    }

    fn reload(&self) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        match draft::now((self.ops.load)()) {
            Ok(read) => self.arrived(read),
            Err(pending) => {
                let shared = self.clone();
                self.saved.tasks.spawn(async move {
                    let read = pending.await;
                    if shared.turn.get() == turn {
                        shared.arrived(read);
                    }
                });
            }
        }
    }

    fn arrived(&self, read: Result<Vec<Open>, String>) {
        self.now.set(wall_ms());
        self.read.set(Some(read));
    }

    /// The status bar's words, reactive.
    pub fn count(&self) -> Option<String> {
        self.read.with(count_label)
    }

    fn dismiss(&self, id: Uuid) {
        if self.busy.with_untracked(|busy| busy.contains(&id)) {
            return;
        }
        self.busy.update(|busy| {
            busy.insert(id);
        });
        self.errors.update(|errors| {
            errors.remove(&id);
        });
        match draft::now((self.ops.dismiss)(id)) {
            Ok(result) => self.dismissed(id, result),
            Err(pending) => {
                let shared = self.clone();
                self.saved.tasks.spawn(async move {
                    let result = pending.await;
                    shared.dismissed(id, result);
                });
            }
        }
    }

    fn dismissed(&self, id: Uuid, result: Result<(), String>) {
        self.busy.update(|busy| {
            busy.remove(&id);
        });
        if let Err(error) = result {
            self.errors.update(|errors| {
                errors.insert(id, error);
            });
        }
        self.reload();
    }

    /// The panel in `slot`.
    pub fn view(&self, slot: Slot) -> View {
        let shared = self.clone();
        let reads = self.read.clone();
        // What stands instead of the rows; the rows follow their own data.
        let words = switch_or_none(
            move || {
                reads.with(|read| match read {
                    None => Some((false, "Reading the incidents…".to_string())),
                    Some(Err(error)) => Some((true, error.clone())),
                    Some(Ok(open)) if open.is_empty() => Some((
                        false,
                        "No open incidents. When the same failure stops two tasks, they wait here together, and one is tried again until it works.".into(),
                    )),
                    Some(Ok(_)) => None,
                })
            },
            move |words, _| {
                words.map(|(failed, words)| {
                    crate::form::says(slot.id("incidents-words"), words)
                        .p(12.)
                        .text_color(if failed { tok::DANGER } else { tok::TEXT_TERTIARY })
                })
            },
        );
        let reads = self.read.clone();
        let rows = crate::list::rows(
            &self.saved.runtime,
            move || {
                reads.with(|read| match read {
                    Some(Ok(open)) => open.iter().map(|one| (one.id, one.clone())).collect(),
                    _ => Vec::new(),
                })
            },
            move |_, open| shared.card(slot, open),
        );
        column().id(slot.id("incidents")).w_full().h_full().child(
            crate::list::scrolled(self.saved.runtime.signal(0.)).w_full().grow().min_h(0.).child(
                column().w_full().pr(14.).child(words).child(rows.flex_col().w_full().gap(8.).p(8.)),
            ),
        )
    }

    fn card(&self, slot: Slot, open: Open) -> View {
        let key = open.id;
        let id = |part: &str| slot.id(&format!("incident-{key}-{part}"));
        let quiet = |part: &str, words: String| crate::form::says(id(part), words).text_color(tok::TEXT_TERTIARY);

        let (act, busy) = (self.clone(), self.busy.clone());
        let head = row()
            .w_full()
            .gap(8.)
            .items_center()
            .child(
                text(open.summary.clone())
                    .id(id("summary"))
                    .selectable(true)
                    .grow()
                    .min_w(0.)
                    .text_wrap(true)
                    .text_size(crate::theme::TEXT_MD)
                    .font_weight(500),
            )
            .child(
                crate::form::action(id("dismiss"), "Dismiss", move || act.dismiss(key))
                    .shrink_0()
                    .accessible_label(match open.parked.len() {
                        0 => format!("Dismiss {}", open.summary),
                        n => format!("Dismiss {} and let its {n} parked task{} go on", open.summary, if n == 1 { "" } else { "s" }),
                    })
                    .disabled_when(move || busy.with(|busy| busy.contains(&key))),
            );

        let (now, said, since_id, next_id) = (self.now.clone(), open.clone(), id("since"), id("next"));
        let times = switch(
            move || {
                let now = now.get();
                (standing(&said, now), said.next_try(now))
            },
            move |(since, next), _| {
                column()
                    .w_full()
                    .gap(2.)
                    .child(crate::form::says(next_id.clone(), next))
                    .child(crate::form::says(since_id.clone(), since).text_color(tok::TEXT_TERTIARY))
            },
        );
        let mut card = column()
            .id(id("card"))
            .w_full()
            .gap(6.)
            .p(10.)
            .rounded(crate::theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .child(head)
            .child(times);
        if !open.error.trim().is_empty() {
            card = card.child(crate::form::says(id("error"), open.error.trim().to_string()));
        }
        if let Some(asked) = &open.asked_on {
            card = card
                .child(quiet("asked", "It asked you about this on:".into()))
                .child(self.task_link(id("asked-task"), asked.node, &asked.title));
        }
        if open.parked.is_empty() {
            card = card.child(quiet("parked", "No task is parked on it.".into()));
        } else {
            let mut parked = column().w_full().gap(2.).child(quiet(
                "parked",
                match open.parked.len() {
                    1 => "1 task parked on it".into(),
                    n => format!("{n} tasks parked on it"),
                },
            ));
            for task in &open.parked {
                parked = parked.child(
                    row()
                        .w_full()
                        .gap(8.)
                        .items_center()
                        .child(self.task_link(id(&format!("task-{}", task.node)), task.node, &task.title).min_w(0.))
                        .child(
                            text(if task.trying { "being tried now".to_string() } else { task.operation.clone() })
                                .id(id(&format!("operation-{}", task.node)))
                                .selectable(true)
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        ),
                );
            }
            card = card.child(parked);
        }
        let (errors, error_id) = (self.errors.clone(), id("dismiss-error"));
        card.child(switch_or_none(
            move || errors.with(|errors| errors.get(&key).cloned()),
            move |error, _| error.map(|error| crate::form::says(error_id.clone(), error).text_color(tok::DANGER)),
        ))
    }

    fn task_link(&self, id: String, node: Uuid, title: &str) -> View {
        let show = self.show.clone();
        crate::form::link(id, title, format!("Show {title}"), move || show(node.to_string()))
    }

    /// The inspector's line on a parked task: the incident that holds it, which
    /// opens the panel, and when it is tried again. Nothing on any other task.
    pub fn line(&self, slot: Slot, node: Uuid) -> View {
        let (read, now, open) = (self.read.clone(), self.now.clone(), self.open.clone());
        switch_or_none(
            move || {
                read.with(|read| {
                    let on = read.as_ref()?.as_ref().ok()?.iter().find(|open| open.holds(node).is_some())?;
                    Some((on.summary.clone(), on.next_try(now.get())))
                })
            },
            move |on, _| {
                let (summary, next) = on?;
                let open = open.clone();
                Some(inspect_more::pair(
                    "Parked on",
                    column()
                        .gap(2.)
                        .child(crate::form::link(slot.id("incident-line"), &summary, format!("Show the incident {summary}"), move || open()))
                        .child(crate::form::says(slot.id("incident-line-next"), next).text_color(tok::TEXT_TERTIARY)),
                ))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Open {
        Open {
            id: Uuid::new_v4(),
            summary: "GitHub auth failing".into(),
            notice: false,
            first_seen: 0,
            last_seen: 0,
            failed_tries: 0,
            next_try_at: None,
            investigating: false,
            asked_on: None,
            parked: Vec::new(),
            error: String::new(),
        }
    }

    #[test]
    fn the_count_is_there_only_while_there_is_something_to_open() {
        assert_eq!(count_label(&None), None, "not read yet");
        assert_eq!(count_label(&Some(Ok(vec![]))), None);
        assert_eq!(count_label(&Some(Ok(vec![open()]))).as_deref(), Some("1 incident"));
        assert_eq!(count_label(&Some(Ok(vec![open(), open()]))).as_deref(), Some("2 incidents"));
        assert_eq!(count_label(&Some(Err("no".into()))).as_deref(), Some("Incidents not read"), "a failed reading is not none");
    }

    #[test]
    fn the_standing_says_since_when_and_who_looks_into_it() {
        let mut one = open();
        assert_eq!(standing(&one, 5 * 60_000), "Since 5m ago");
        one.last_seen = 5 * 60_000;
        one.investigating = true;
        assert_eq!(standing(&one, 5 * 60_000), "Since 5m ago, last seen just now. An agent is looking into it");
    }
}
