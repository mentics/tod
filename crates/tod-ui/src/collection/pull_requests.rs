//! A task's pull requests in the inspector (`doc/redesign/pull-requests.md`):
//! one row for each, in every repository of its work, with where it stands,
//! and, while the task is in a pull request state, its labels, whether it is
//! ready for review, and its reviewer. A choice is kept until **Update pull
//! request…** has said what GitHub will be told and the user confirms it.
//! Everything known or decided here is `tod_core::pr_panel`'s.
//!
//! GitHub is read when a task that has work there is shown and stays shown, and
//! when asked; never on every change of the data.

use super::{SavedCollection, Slot, control, draft::{self, Pending}, inspect_more};
use crate::form::{self, Choice as Entry, says};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::{Duration, Instant},
};
use tod_core::{
    pr_actions::PrFacts,
    pr_choices::Choice,
    pr_panel::{self, Board, Line, Links, Plan, Standing, Tone, Which},
};
use tod_store::github::{NodePr, PullState, RepoLabel, Reviewer};
use uuid::Uuid;
use zgx::{
    compose::{prelude::*, text_signal},
    input::{EventPhase, InputEvent, Key},
    platform::PlatformService,
    reactive::Signal,
    theme::tok,
};

/// How the section reaches the data root and GitHub.
#[derive(Clone)]
pub(crate) struct Ops {
    /// Done once a task has been shown long enough to read its pull requests.
    pub settle: Rc<dyn Fn() -> Pending<()>>,
    pub links: Rc<dyn Fn(Uuid) -> Pending<Links>>,
    /// Read them; `true` asks GitHub again about the ones already looked at.
    pub load: Rc<dyn Fn(Uuid, Which, bool) -> Pending<Board>>,
    pub choose: Rc<dyn Fn(NodePr, Choice) -> Pending<()>>,
    pub labels: Rc<dyn Fn(NodePr) -> Pending<Vec<RepoLabel>>>,
    pub reviewers: Rc<dyn Fn(NodePr) -> Pending<Vec<Reviewer>>>,
    pub send: Rc<dyn Fn(Uuid, PrFacts, Choice) -> Pending<()>>,
}

/// Showing a task again reads GitHub again only after this long.
const STALE: Duration = Duration::from_secs(60);

/// What is known and under way for one task.
#[derive(Clone, Default, PartialEq)]
struct Known {
    links: Option<Result<Links, String>>,
    board: Option<Board>,
    /// When the board was read, as the clock said.
    read_at: Option<String>,
    /// Why the last read failed; the board before it stays.
    error: Option<String>,
    reading: bool,
    only: Option<PullState>,
    /// By pull request: what is being done to it, and why the last thing
    /// failed.
    busy: BTreeMap<String, &'static str>,
    failed: BTreeMap<String, String>,
    /// By pull request: the change waiting for the user's yes.
    asking: BTreeMap<String, (PrFacts, Choice)>,
}

impl Known {
    fn standing(&self, key: &str) -> Option<&Standing> {
        self.pull(key)?.standing.as_ref()?.as_ref().ok()
    }

    fn standing_mut(&mut self, key: &str) -> Option<&mut Standing> {
        let pulls = self.board.as_mut()?.repos.iter_mut().flat_map(|repo| &mut repo.pulls);
        pulls.into_iter().find(|pull| pull_key(&pull.pr) == key)?.standing.as_mut()?.as_mut().ok()
    }

    fn pull(&self, key: &str) -> Option<&pr_panel::Pull> {
        self.board.as_ref()?.repos.iter().flat_map(|repo| &repo.pulls).find(|pull| pull_key(&pull.pr) == key)
    }

    fn links(&self) -> Option<&Links> {
        self.links.as_ref()?.as_ref().ok()
    }

    /// Take a new reading, keeping what the user chose while it was read and
    /// dropping a confirmation that no longer says what would happen.
    fn take(&mut self, mut board: Board, touched: &BTreeSet<String>) {
        for key in touched {
            let Some(choice) = self.standing(key).map(|standing| standing.choice.clone()) else { continue };
            let pulls = board.repos.iter_mut().flat_map(|repo| &mut repo.pulls);
            if let Some(Ok(standing)) = pulls.into_iter().find(|pull| pull_key(&pull.pr) == *key).and_then(|pull| pull.standing.as_mut()) {
                standing.choice = pr_panel::unsent(&choice, &standing.facts);
            }
        }
        self.board = Some(board);
        let asking = std::mem::take(&mut self.asking);
        self.asking = asking
            .into_iter()
            .filter(|(key, (facts, choice))| self.standing(key).is_some_and(|now| now.facts == *facts && now.choice == *choice))
            .collect();
    }
}

fn pull_key(pr: &NodePr) -> String {
    format!("{}-{}-{}", pr.owner, pr.repo, pr.pr_number).to_lowercase()
}

/// What of a task's reading is not shown: which was asked for, and when.
#[derive(Default)]
struct Reads {
    links_turn: Option<u64>,
    /// The latest read asked for; an older one's answer is dropped.
    latest: u64,
    /// What the shown board was read for, and when.
    read_for: Option<(Links, Instant)>,
    /// The pull requests whose choice changed since the latest read began.
    touched: BTreeSet<String>,
}

pub(crate) struct Shared {
    ops: Ops,
    known: Signal<BTreeMap<Uuid, Known>>,
    reads: RefCell<BTreeMap<Uuid, Reads>>,
    /// The task each slot shows.
    shown: RefCell<BTreeMap<crate::shell::layout::SlotId, Uuid>>,
    /// The choices being stored; `true` when one changed again meanwhile.
    storing: RefCell<BTreeMap<String, bool>>,
}

impl Shared {
    pub(super) fn new(saved: &SavedCollection, ops: Ops) -> Rc<Self> {
        Rc::new(Self {
            ops,
            known: saved.runtime.signal(BTreeMap::new()),
            reads: Default::default(),
            shown: Default::default(),
            storing: Default::default(),
        })
    }

    fn known<R>(&self, node: Uuid, read: impl FnOnce(&Known) -> R) -> R {
        self.known.with(|all| read(all.get(&node).unwrap_or(&Known::default())))
    }

    fn peek<R>(&self, node: Uuid, read: impl FnOnce(&Known) -> R) -> R {
        self.known.with_untracked(|all| read(all.get(&node).unwrap_or(&Known::default())))
    }

    fn change(&self, node: Uuid, change: impl FnOnce(&mut Known)) {
        self.known.update(|all| change(all.entry(node).or_default()));
    }

    /// Run `then` with what `work` ends in: at once when it is already done.
    fn when<T: 'static>(self: &Rc<Self>, saved: &Rc<SavedCollection>, work: Pending<T>, then: impl FnOnce(&Rc<Self>, Result<T, String>) + 'static) {
        match draft::now(work) {
            Ok(result) => then(self, result),
            Err(pending) => {
                let shared = self.clone();
                saved.tasks.spawn(async move {
                    let result = pending.await;
                    then(&shared, result);
                });
            }
        }
    }

    /// `slot` shows the task from now on. A reading that has aged is read again.
    fn show(&self, slot: Slot, node: Uuid) {
        self.shown.borrow_mut().insert(slot.0, node);
        if let Some(reads) = self.reads.borrow_mut().get_mut(&node)
            && reads.read_for.as_ref().is_some_and(|(_, at)| at.elapsed() > STALE)
        {
            reads.read_for = None;
            reads.links_turn = None;
        }
    }

    /// Read the task's links again when the data changed (reactive), and
    /// GitHub when they are new or changed.
    fn follow(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid) {
        let turn = saved.extras.refreshed.get();
        {
            let mut reads = self.reads.borrow_mut();
            let reads = reads.entry(node).or_default();
            if reads.links_turn == Some(turn) {
                return;
            }
            reads.links_turn = Some(turn);
        }
        let data = saved.clone();
        self.when(saved, (self.ops.links)(node), move |shared, links| {
            if shared.reads.borrow().get(&node).and_then(|reads| reads.links_turn) != Some(turn) {
                return;
            }
            if shared.peek(node, |known| known.links.as_ref() != Some(&links)) {
                shared.change(node, |known| known.links = Some(links.clone()));
            }
            let Ok(links) = links else { return };
            let due = match shared.reads.borrow().get(&node).and_then(|reads| reads.read_for.as_ref()) {
                None => true,
                Some((read_for, _)) => *read_for != links,
            };
            if !(due && links.active() && !links.linked.is_empty()) {
                return;
            }
            let later = data.clone();
            shared.when(&data, (shared.ops.settle)(), move |shared, _| {
                if shared.shown.borrow().values().any(|shown| *shown == node) {
                    // Only these unasked: the others run git, which may wake a sandbox.
                    shared.load(&later, node, Which::Linked, false);
                }
            });
        });
    }

    fn load(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid, which: Which, again: bool) {
        let mine = {
            let mut reads = self.reads.borrow_mut();
            let reads = reads.entry(node).or_default();
            reads.latest += 1;
            reads.touched.clear();
            reads.read_for = self.peek(node, |known| known.links().cloned()).map(|links| (links, Instant::now()));
            reads.latest
        };
        self.change(node, |known| known.reading = true);
        self.when(saved, (self.ops.load)(node, which, again), move |shared, result| {
            let touched = match shared.reads.borrow().get(&node) {
                Some(reads) if reads.latest == mine => reads.touched.clone(),
                _ => return,
            };
            shared.change(node, |known| {
                known.reading = false;
                match result {
                    Ok(board) => {
                        known.take(board, &touched);
                        known.error = None;
                        known.read_at = Some(chrono::Local::now().format("%H:%M").to_string());
                    }
                    Err(error) => known.error = Some(error),
                }
            });
        });
    }

    /// Change what is chosen for a pull request, and keep it.
    fn choose(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid, key: &str, change: impl FnOnce(&mut Choice)) {
        if let Some(reads) = self.reads.borrow_mut().get_mut(&node) {
            reads.touched.insert(key.to_string());
        }
        self.change(node, |known| {
            known.asking.remove(key);
            known.failed.remove(key);
            if let Some(standing) = known.standing_mut(key) {
                change(&mut standing.choice);
                standing.choice = pr_panel::unsent(&standing.choice, &standing.facts);
            }
        });
        self.store(saved, node, key.to_string());
    }

    /// Store the choice as it stands; one store at a time, so the last wins.
    fn store(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid, key: String) {
        if let Some(again) = self.storing.borrow_mut().get_mut(&key) {
            *again = true;
            return;
        }
        let Some((pr, choice)) = self.peek(node, |known| Some((known.pull(&key)?.pr.clone(), known.standing(&key)?.choice.clone()))) else {
            return;
        };
        self.storing.borrow_mut().insert(key.clone(), false);
        let data = saved.clone();
        self.when(saved, (self.ops.choose)(pr, choice), move |shared, result| {
            let again = shared.storing.borrow_mut().remove(&key).unwrap_or_default();
            if let Err(error) = result {
                shared.change(node, |known| {
                    known.failed.insert(key.clone(), format!("Could not keep the choice: {error}"));
                });
            }
            if again {
                shared.store(&data, node, key);
            }
        });
    }

    /// Do `what` to a pull request, unless something is being done to it.
    fn work<T: 'static>(
        self: &Rc<Self>,
        saved: &Rc<SavedCollection>,
        node: Uuid,
        key: &str,
        what: &'static str,
        work: impl FnOnce(&Ops) -> Pending<T>,
        then: impl FnOnce(&Rc<Self>, Option<T>) + 'static,
    ) {
        if self.peek(node, |known| known.busy.contains_key(key)) {
            return;
        }
        self.change(node, |known| {
            known.busy.insert(key.to_string(), what);
            known.failed.remove(key);
        });
        let key = key.to_string();
        self.when(saved, work(&self.ops), move |shared, result| {
            let mut got = None;
            shared.change(node, |known| {
                known.busy.remove(&key);
                match result {
                    Ok(value) => got = Some(value),
                    Err(error) => {
                        known.failed.insert(key.clone(), error);
                    }
                }
            });
            then(shared, got);
        });
    }

    fn refresh_labels(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid, key: &str) {
        let Some(pr) = self.peek(node, |known| known.pull(key).map(|pull| pull.pr.clone())) else { return };
        let at = key.to_string();
        self.work(saved, node, key, "Reading the labels…", |ops| (ops.labels)(pr), move |shared, labels| {
            shared.change(node, |known| {
                if let (Some(standing), Some(labels)) = (known.standing_mut(&at), labels) {
                    standing.labels = labels;
                }
            });
        });
    }

    fn refresh_reviewers(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid, key: &str) {
        let Some(pr) = self.peek(node, |known| known.pull(key).map(|pull| pull.pr.clone())) else { return };
        let at = key.to_string();
        self.work(saved, node, key, "Reading the reviewers…", |ops| (ops.reviewers)(pr), move |shared, people| {
            shared.change(node, |known| {
                if let (Some(standing), Some(people)) = (known.standing_mut(&at), people) {
                    standing.reviewers = people;
                }
            });
        });
    }

    fn send(self: &Rc<Self>, saved: &Rc<SavedCollection>, node: Uuid, key: &str) {
        let mut asked = None;
        self.change(node, |known| asked = known.asking.remove(key));
        let Some((facts, choice)) = asked else { return };
        let data = saved.clone();
        self.work(saved, node, key, "Updating GitHub…", |ops| (ops.send)(node, facts, choice), move |shared, _| {
            // Whatever was sent before a failure stays sent: look again.
            let which = shared.peek(node, |known| known.board.as_ref().map(|board| board.which)).unwrap_or_default();
            shared.load(&data, node, which, true);
        });
    }
}

/// What makes the section's views: the task, and the slot it shows in.
#[derive(Clone)]
struct Here {
    slot: Slot,
    saved: Rc<SavedCollection>,
    shared: Rc<Shared>,
    node: Uuid,
}

impl Here {
    fn id(&self, part: &str) -> String {
        self.slot.id(&format!("pulls-{part}"))
    }
}

/// The inspector's section: nothing on a task with no pull request and no
/// repository to look in.
pub(super) fn section(slot: Slot, saved: &Rc<SavedCollection>, item: &str) -> View {
    let (Ok(node), Some(shared)) = (item.parse::<Uuid>(), saved.pull_requests.borrow().clone()) else {
        return column();
    };
    shared.show(slot, node);
    let here = Here { slot, saved: saved.clone(), shared, node };
    let follow = here.clone();
    switch_or_none(
        move || {
            follow.shared.follow(&follow.saved, node);
            follow.shared.known(node, |known| match &known.links {
                Some(Ok(links)) => links.any().then_some(None),
                Some(Err(error)) => Some(Some(error.clone())),
                None => None,
            })
        },
        move |shown, _| {
            let out = column().w_full().gap(6.).id(here.id("section")).child(inspect_more::label("Pull requests"));
            Some(match shown? {
                Some(error) => out.child(says(here.id("links-error"), error).text_color(tok::DANGER)),
                None => out.child(head(&here)).child(rows(&here)),
            })
        },
    )
}

/// What to look at, and what the last look came to.
fn head(here: &Here) -> View {
    let look = |name: &'static str, part: &'static str, which: Option<Which>, hint: &'static str| -> Rc<dyn Fn() -> View> {
        let here = here.clone();
        Rc::new(move || {
            let (from, state) = (here.clone(), here.clone());
            control(name)
                .id(here.id(part))
                .accessible_label(format!("{name}: {hint}"))
                .disabled_when(move || state.shared.known(state.node, |known| known.reading))
                .on_click(move || {
                    let shown = from.shared.peek(from.node, |known| known.board.as_ref().map(|board| board.which)).unwrap_or_default();
                    from.shared.load(&from.saved, from.node, which.unwrap_or(shown), true);
                })
        })
    };
    let check = look("Check GitHub again", "check", None, "read these pull requests again");
    let from_branch = look("From its branch", "branch", Some(Which::Branch), "every pull request from the task's branch, in each repository of its work");
    let open = look("Every open one", "open", Some(Which::AllOpen), "every open pull request in the repositories of its work");
    let offered = |has: fn(&Links) -> bool, make: Rc<dyn Fn() -> View>| {
        let here = here.clone();
        switch_or_none(
            move || here.shared.known(here.node, |known| known.links().is_some_and(has)),
            move |shown, _| shown.then(|| make()),
        )
    };
    let buttons = row()
        .w_full()
        .flex_wrap()
        .gap(6.)
        .child(offered(|links| !links.linked.is_empty(), check))
        .child(offered(|links| links.has_files, from_branch))
        .child(offered(|links| links.has_files, open));
    let (status, status_id) = (here.clone(), here.id("status"));
    let (problems, filter) = (here.clone(), here.clone());
    column()
        .w_full()
        .gap(6.)
        .child(buttons)
        .child(switch_or_none(
            move || status.shared.known(status.node, status_line),
            move |words, _| words.map(|words| says(status_id.clone(), words).text_color(tok::TEXT_TERTIARY)),
        ))
        .child(switch_or_none(
            move || problems.shared.known(problems.node, |known| (known.error.clone(), warnings(known))),
            {
                let here = here.clone();
                move |(error, warnings): (Option<String>, Vec<String>), _| {
                    (error.is_some() || !warnings.is_empty()).then(|| {
                        let mut out = column().w_full().gap(4.);
                        if let Some(error) = error {
                            out = out.child(says(here.id("error"), error).text_color(tok::DANGER));
                        }
                        for (n, warning) in warnings.into_iter().enumerate() {
                            out = out.child(says(here.id(&format!("warning-{n}")), warning).text_color(tok::DANGER));
                        }
                        out
                    })
                }
            },
        ))
        .child(switch_or_none(
            move || filter.shared.known(filter.node, |known| known.only.is_some() || count(known) > 1),
            {
                let here = here.clone();
                move |several: bool, _| several.then(|| state_filter(&here))
            },
        ))
}

fn count(known: &Known) -> usize {
    known.board.as_ref().map_or(0, |board| board.repos.iter().map(|repo| repo.pulls.len()).sum())
}

fn status_line(known: &Known) -> Option<String> {
    if known.reading {
        return Some("Reading GitHub…".into());
    }
    let links = known.links()?;
    match (&known.board, &known.read_at) {
        (Some(board), Some(at)) => {
            let which = match (board.which, &board.branch) {
                (Which::Linked, _) => "The ones linked to the task".to_string(),
                (Which::Branch, Some(branch)) => format!("From {branch}, and the ones linked to the task"),
                (Which::Branch, None) => "The ones linked to the task".to_string(),
                (Which::AllOpen, _) => "Every open one in the repositories of its work".to_string(),
            };
            Some(format!("{which}. Read at {at}"))
        }
        _ if links.linked.is_empty() => Some("None is linked to the task".into()),
        // An unread one is named, and opens, before GitHub is asked.
        _ => Some("Not read from GitHub yet".into()),
    }
}

fn warnings(known: &Known) -> Vec<String> {
    let links = known.links().map(|links| links.invalid.as_slice()).unwrap_or_default();
    let mut out: Vec<String> = links.iter().map(|link| format!("Not a pull request's link: {link}")).collect();
    out.extend(known.board.iter().flat_map(|board| board.warnings.iter().cloned()));
    out
}

fn state_filter(here: &Here) -> View {
    let (now, pick) = (here.clone(), here.clone());
    let key = |state: PullState| pr_panel::state_word(state).to_string();
    form::named(
        "Show",
        form::picker(
            here.id("filter"),
            "Pull requests shown",
            move || now.shared.known(now.node, |known| known.only.map(key)).unwrap_or_default(),
            move || {
                let mut all = vec![Entry::new("", "Any state")];
                all.extend(pr_panel::STATES.map(|state| Entry::new(key(state), key(state))));
                all
            },
            move |picked| {
                let only = pr_panel::STATES.into_iter().find(|state| key(*state) == picked);
                pick.shared.change(pick.node, |known| known.only = only);
            },
        ),
    )
}

/// One row of the section.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// A linked one GitHub has not been asked about.
    Unread(NodePr),
    Repo(String),
    Note(String),
    Failed(String),
    Pull(NodePr),
}

fn shown_rows(known: &Known) -> Vec<(String, Row)> {
    let Some(board) = &known.board else {
        let linked = known.links().map(|links| links.linked.as_slice()).unwrap_or_default();
        return linked.iter().map(|pr| (format!("unread-{}", pull_key(pr)), Row::Unread(pr.clone()))).collect();
    };
    let mut out = Vec::new();
    for (n, repo) in board.repos.iter().enumerate() {
        let pulls: Vec<_> = repo.pulls.iter().filter(|pull| known.only.is_none_or(|only| only == pull.summary.state)).collect();
        if known.only.is_some() && pulls.is_empty() && repo.failed.is_none() {
            continue;
        }
        out.push((format!("repo-{n}"), Row::Repo(repo.heading.clone())));
        out.extend(repo.note.iter().map(|note| (format!("note-{n}"), Row::Note(note.clone()))));
        out.extend(repo.failed.iter().map(|error| (format!("failed-{n}"), Row::Failed(error.clone()))));
        out.extend(pulls.into_iter().map(|pull| (pull_key(&pull.pr), Row::Pull(pull.pr.clone()))));
    }
    if let (Some(only), true) = (known.only, out.is_empty()) {
        out.push(("none".into(), Row::Note(format!("None is {}", pr_panel::state_word(only).to_lowercase()))));
    }
    out
}

fn rows(here: &Here) -> View {
    let (read, here) = (here.clone(), here.clone());
    let runtime = here.saved.runtime.clone();
    crate::list::rows(
        &runtime,
        move || read.shared.known(read.node, shown_rows),
        move |key: String, row: Row| match row {
            Row::Unread(pr) => title(&here, &key, &pr, &tod_core::pr_readiness::pr_label(&pr), None),
            Row::Repo(heading) => text(heading)
                .id(here.id(&key))
                .selectable(true)
                .w_full()
                .text_wrap(true)
                .text_size(crate::theme::TEXT_XS)
                .text_color(tok::TEXT_TERTIARY),
            Row::Note(note) => says(here.id(&key), note).text_color(tok::TEXT_TERTIARY),
            Row::Failed(error) => says(here.id(&key), error).text_color(tok::DANGER),
            Row::Pull(pr) => pull(&here, key, pr),
        },
    )
    .flex_col()
    .w_full()
    .gap(6.)
}

/// A pull request's name, which opens it on GitHub, its state, and Copy link.
fn title(here: &Here, key: &str, pr: &NodePr, words: &str, state: Option<PullState>) -> View {
    // The title leads to the pull request, and a ticket id in it to the ticket.
    let run = crate::markdown::Run { text: words.to_string(), ..Default::default() };
    let links = tod_core::ref_links::current();
    let mut spans: Vec<TextSpan> = crate::links::split(std::slice::from_ref(&run), &links)
        .into_iter()
        .map(|(run, ticket)| {
            text_span(run.text).text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT).href(ticket.unwrap_or_else(|| pr.url.clone()))
        })
        .collect();
    let after = state.map(|state| format!(" · {}", pr_panel::state_word(state))).unwrap_or_default();
    let (here, key, url) = (here.clone(), key.to_string(), pr.url.clone());
    let name = tod_core::pr_readiness::pr_label(pr);
    row()
        .w_full()
        .gap(8.)
        .items_start()
        .child(
            rich_text()
                .id(here.id(&format!("{key}-title")))
                .selectable(true)
                .grow()
                .min_w(0.)
                .text_wrap(true)
                .text_color(tok::TEXT_SECONDARY)
                .children({
                    spans.push(text_span(after).text_size(crate::theme::TEXT_SM));
                    spans
                }),
        )
        .child(component(move |cx| {
            let platform = cx.try_service::<PlatformService>();
            let copied = cx.state("Copy link");
            let said = copied.clone();
            form::link(here.id(&format!("{key}-copy")), "", format!("Copy the link to {name}"), move || {
                let done = platform.as_ref().is_some_and(|platform| platform.0.set_clipboard_text(url.clone()));
                copied.set(if done { "Copied" } else { "Could not copy" });
            })
            .child(text_signal(move || said.get().to_string()).text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT))
        }))
}

fn pull(here: &Here, key: String, pr: NodePr) -> View {
    let part = |name: &str| here.id(&format!("{key}-{name}"));
    let (summary, at) = (here.clone(), key.clone());
    let (stand, stand_at) = (here.clone(), key.clone());
    let (acts, acts_at) = (here.clone(), key.clone());
    column()
        .id(part("card"))
        .w_full()
        .gap(6.)
        .p(10.)
        .rounded(crate::theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .child(switch_or_none(
            move || summary.shared.known(summary.node, |known| known.pull(&at).map(|pull| (pull.summary.title.clone(), pull.summary.state))),
            {
                let (here, key) = (here.clone(), key.clone());
                move |shown, _| {
                    let (words, state) = shown?;
                    Some(title(&here, &key, &pr, &format!("#{} {words}", pr.pr_number), Some(state)))
                }
            },
        ))
        .child(switch_or_none(
            move || stand.shared.known(stand.node, |known| known.pull(&stand_at).and_then(|pull| pull.standing.clone()).map(shown_standing)),
            {
                let (here, key) = (here.clone(), key.clone());
                move |shown: Option<Result<Shown, String>>, _| shown.map(|shown| standing(&here, &key, shown))
            },
        ))
        .child(switch_or_none(
            move || acts.shared.known(acts.node, |known| known.links().is_some_and(Links::active) && known.standing(&acts_at).is_some()),
            {
                let (here, key) = (here.clone(), key.clone());
                move |active: bool, _| active.then(|| controls(&here, &key))
            },
        ))
}

/// The parts of a standing that are only read.
#[derive(Clone, PartialEq)]
struct Shown {
    warning: Option<String>,
    lines: Vec<Line>,
    because: Option<String>,
}

fn shown_standing(standing: Result<Standing, String>) -> Result<Shown, String> {
    standing.map(|standing| {
        let warning = standing.facts.ready_warning();
        let mut lines = vec![standing.ready_line()];
        lines.extend(standing.lines.iter().cloned());
        Shown { because: standing.not_ready_because(), warning, lines }
    })
}

fn standing(here: &Here, key: &str, shown: Result<Shown, String>) -> View {
    let part = |name: &str| here.id(&format!("{key}-{name}"));
    let shown = match shown {
        Ok(shown) => shown,
        Err(error) => return says(part("unread"), error).text_color(tok::DANGER),
    };
    let mut out = column().w_full().gap(4.);
    if let Some(warning) = shown.warning {
        out = out.child(warned(part("ready-warning"), warning));
    }
    for (n, line) in shown.lines.into_iter().enumerate() {
        // The mark says it too: colour never does alone.
        let (mark, ink) = match line.tone {
            Tone::Clear => ("✓", tok::TEXT_SECONDARY),
            Tone::Attention => ("!", tok::TEXT_PRIMARY),
            Tone::Plain => ("", tok::TEXT_SECONDARY),
        };
        out = out.child(
            row()
                .w_full()
                .gap(6.)
                .items_start()
                .child(text(mark).w(10.).shrink_0().text_size(crate::theme::TEXT_SM).font_weight(600))
                .child(text(line.name).w(78.).shrink_0().text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                .child(says(part(&format!("line-{n}")), line.text).grow().min_w(0.).text_color(ink)),
        );
        if n == 0 && let Some(because) = &shown.because {
            out = out.child(says(part("because"), because.clone()).pl(16.).text_color(tok::TEXT_TERTIARY));
        }
    }
    out
}

fn warned(id: String, words: String) -> View {
    column()
        .w_full()
        .p(8.)
        .rounded(crate::theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::DANGER)
        .child(says(id, words).text_color(tok::TEXT_PRIMARY))
}

const DRAFT: &str = "draft";
const READY: &str = "ready";

fn controls(here: &Here, key: &str) -> View {
    let part = |name: &str| here.id(&format!("{key}-{name}"));
    let read = |of: fn(&Standing) -> String| {
        let (here, key) = (here.clone(), key.to_string());
        move || here.shared.known(here.node, |known| known.standing(&key).map(of)).unwrap_or_default()
    };
    let options = |of: fn(&Standing) -> Vec<Entry>| {
        let (here, key) = (here.clone(), key.to_string());
        move || here.shared.known(here.node, |known| known.standing(&key).map(of)).unwrap_or_default()
    };
    let choose = |change: fn(&mut Standing, String)| {
        let (here, key) = (here.clone(), key.to_string());
        move |picked: String| {
            let Some(mut standing) = here.shared.peek(here.node, |known| known.standing(&key).cloned()) else { return };
            change(&mut standing, picked);
            here.shared.choose(&here.saved, here.node, &key, |choice| *choice = standing.choice);
        }
    };
    let (labels, people) = ((here.clone(), key.to_string()), (here.clone(), key.to_string()));
    let (status, status_at) = (here.clone(), key.to_string());
    let (failed, failed_at) = (here.clone(), key.to_string());
    let (failed_id, status_id) = (part("failed"), part("status"));
    column()
        .w_full()
        .gap(6.)
        .child(form::named(
            "Labels",
            search(
                Search { id: part("labels"), name: "Labels", closes: false },
                read(|standing| {
                    let labels = labels_of(standing);
                    if labels.is_empty() { "None".into() } else { labels.join(", ") }
                }),
                {
                    let (here, key) = labels.clone();
                    move || here.shared.known(here.node, |known| known.standing(&key).map(labels_of)).unwrap_or_default()
                },
                options(label_options),
                choose(|standing, label| {
                    let mut labels = labels_of(standing);
                    match labels.iter().position(|l| *l == label) {
                        Some(at) => drop(labels.remove(at)),
                        None => labels.push(label),
                    }
                    standing.choice.labels = Some(labels);
                }),
                move || labels.0.shared.refresh_labels(&labels.0.saved, labels.0.node, &labels.1),
            ),
        ))
        .child(form::named(
            "State",
            form::picker(
                part("state"),
                "State",
                read(|standing| if standing.choice.open.unwrap_or(standing.facts.is_open()) { READY } else { DRAFT }.into()),
                || vec![Entry::new(DRAFT, "Draft"), Entry::new(READY, "Ready for review")],
                choose(|standing, picked| standing.choice.open = Some(picked == READY)),
            ),
        ))
        .child(form::named(
            "Reviewer",
            search(
                Search { id: part("reviewer"), name: "Reviewer", closes: true },
                read(|standing| reviewer_of(standing).unwrap_or_else(|| "Nobody asked".into())),
                {
                    let (here, key) = people.clone();
                    move || here.shared.known(here.node, |known| known.standing(&key).and_then(reviewer_of)).into_iter().collect()
                },
                options(reviewer_options),
                // The one already chosen is taken back.
                choose(|standing, login| standing.choice.reviewer = (standing.choice.reviewer.as_ref() != Some(&login)).then_some(login)),
                move || people.0.shared.refresh_reviewers(&people.0.saved, people.0.node, &people.1),
            ),
        ))
        .child(switch_or_none(
            move || failed.shared.known(failed.node, |known| known.failed.get(&failed_at).cloned()),
            move |error, _| error.map(|error| says(failed_id.clone(), error).text_color(tok::DANGER)),
        ))
        .child(switch_or_none(
            move || {
                status.shared.known(status.node, |known| {
                    let unsent = known.standing(&status_at).is_some_and(|standing| !standing.choice.is_empty());
                    known.busy.get(&status_at).copied().or(unsent.then_some("Not sent to GitHub yet"))
                })
            },
            move |words, _| words.map(|words| says(status_id.clone(), words).text_color(tok::TEXT_TERTIARY)),
        ))
        .child(update(here, key))
}

fn labels_of(standing: &Standing) -> Vec<String> {
    standing.choice.labels.clone().unwrap_or_else(|| standing.facts.labels.clone())
}

fn reviewer_of(standing: &Standing) -> Option<String> {
    standing.choice.reviewer.clone().or_else(|| standing.facts.requested_reviewers.first().cloned())
}

/// The repository's labels, and any the pull request has that the list lacks.
fn label_options(standing: &Standing) -> Vec<Entry> {
    let mut names: Vec<String> = standing.labels.iter().map(|label| label.name.clone()).collect();
    for name in labels_of(standing) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.into_iter().map(|name| Entry::new(name.clone(), name)).collect()
}

fn reviewer_options(standing: &Standing) -> Vec<Entry> {
    standing.reviewers.iter().map(|person| Entry::new(person.login.clone(), pr_panel::reviewer_words(person))).collect()
}

/// **Update pull request…**, and what it asks before anything is sent.
fn update(here: &Here, key: &str) -> View {
    let part = |name: &str| here.id(&format!("{key}-{name}"));
    let (offered, offered_at) = (here.clone(), key.to_string());
    let (asking, asking_at) = (here.clone(), key.to_string());
    column()
        .w_full()
        .gap(6.)
        .child(switch_or_none(
            move || {
                offered.shared.known(offered.node, |known| {
                    known.standing(&offered_at).is_some_and(|standing| !standing.choice.is_empty()) && !known.busy.contains_key(&offered_at)
                })
            },
            {
                let (here, key, id) = (here.clone(), key.to_string(), part("update"));
                move |offered: bool, _| {
                    let (here, key) = (here.clone(), key.clone());
                    offered.then(|| {
                        control("Update pull request…").id(id.clone()).on_click(move || {
                            here.shared.change(here.node, |known| {
                                let standing = known.standing(&key).map(|standing| (standing.facts.clone(), standing.choice.clone()));
                                // Pressed again, it takes the question back.
                                if known.asking.remove(&key).is_none() {
                                    known.asking.extend(standing.map(|asked| (key.clone(), asked)));
                                }
                            });
                        })
                    })
                }
            },
        ))
        .child(switch_or_none(
            move || asking.shared.known(asking.node, |known| known.asking.get(&asking_at).map(|(facts, choice)| pr_panel::plan(facts, choice))),
            {
                let (here, key) = (here.clone(), key.to_string());
                move |plan: Option<Plan>, _| plan.map(|plan| confirm(&here, &key, plan))
            },
        ))
}

fn confirm(here: &Here, key: &str, plan: Plan) -> View {
    let part = |name: &str| here.id(&format!("{key}-{name}"));
    let mut out = column()
        .id(part("confirm"))
        .w_full()
        .gap(6.)
        .p(10.)
        .rounded(crate::theme::RADIUS_MD)
        .bg(tok::SURFACE_SUNKEN)
        .child(says(part("confirm-question"), plan.question).text_color(tok::TEXT_PRIMARY).font_weight(500))
        .child(says(part("confirm-steps"), plan.steps.join("\n")));
    if let Some(warning) = plan.warning {
        out = out.child(warned(part("confirm-warning"), warning));
    }
    let (send, cancel, at) = (here.clone(), here.clone(), key.to_string());
    let (sent, cancelled) = (at.clone(), at);
    out.child(
        row()
            .gap(6.)
            .child(control("Cancel").id(part("confirm-cancel")).on_click(move || {
                cancel.shared.change(cancel.node, |known| drop(known.asking.remove(&cancelled)));
            }))
            .child(control("Update on GitHub").id(part("confirm-send")).on_click(move || send.shared.send(&send.saved, send.node, &sent))),
    )
}

struct Search {
    id: String,
    name: &'static str,
    /// Choosing one closes the list.
    closes: bool,
}

/// The value `current`, which opens the list of `options` beneath it, narrowed
/// by typing, with **Refresh this list**.
fn search(
    spec: Search,
    current: impl Fn() -> String + 'static,
    chosen: impl Fn() -> Vec<String> + 'static,
    options: impl Fn() -> Vec<Entry> + 'static,
    pick: impl Fn(String) + 'static,
    refresh: impl Fn() + 'static,
) -> View {
    let Search { id, name, closes } = spec;
    let (current, chosen, options): (Rc<dyn Fn() -> String>, Rc<dyn Fn() -> Vec<String>>, Rc<dyn Fn() -> Vec<Entry>>) =
        (Rc::new(current), Rc::new(chosen), Rc::new(options));
    let (pick, refresh): (Rc<dyn Fn(String)>, Rc<dyn Fn()>) = (Rc::new(pick), Rc::new(refresh));
    component(move |cx| {
        let (open, typed, offset) = (cx.state(false), cx.state(String::new()), cx.state(0.));
        let runtime = cx.runtime();
        let (said, shown, toggled, closing, watched) = (current.clone(), current, open.clone(), open.clone(), open.clone());
        let list_id = id.clone();
        column()
            .w_full()
            .gap(2.)
            .on_event(move |event| {
                if event.phase == EventPhase::Capture
                    && matches!(&event.event, InputEvent::KeyDown { key: Key::Escape, .. })
                    && closing.with_untracked(|open| *open)
                {
                    closing.set(false);
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .child(form::opener(id, move || format!("{name}: {}. Choose another", said()), move || shown(), move || {
                toggled.update(|open| *open = !*open);
            }))
            .child(switch_or_none(
                move || watched.get(),
                move |shown, _| {
                    shown.then(|| {
                        let (options, chosen, pick, open, id) = (options.clone(), chosen.clone(), pick.clone(), open.clone(), list_id.clone());
                        let (word, refresh) = (typed.clone(), refresh.clone());
                        let found = crate::list::rows(
                            &runtime,
                            move || {
                                let (now, word) = (chosen(), word.get());
                                let matches = |option: &Entry| tod_core::fuzzy::fuzzy_matches(word.trim(), &option.label);
                                options().into_iter().filter(matches).map(|o| (o.key.clone(), (now.contains(&o.key), o))).collect()
                            },
                            {
                                let id = id.clone();
                                move |key: String, (selected, option): (bool, Entry)| {
                                    let (pick, open) = (pick.clone(), open.clone());
                                    form::option(format!("{id}-{key}"), selected, option, move || {
                                        if closes {
                                            open.set(false);
                                        }
                                        pick(key.clone());
                                    })
                                }
                            },
                        )
                        .flex_col()
                        .w_full();
                        column()
                            .w_full()
                            .p(4.)
                            .gap(4.)
                            .rounded(crate::theme::RADIUS_MD)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .bg(tok::SURFACE_SUNKEN)
                            .child(form::input(format!("{id}-search"), &format!("Search {}", name.to_lowercase()), "Search", &typed))
                            .child(crate::list::scrolled(offset.clone()).w_full().max_h(220.).child(found.pr(14.)))
                            .child(form::link(format!("{id}-refresh"), "Refresh this list", format!("{name}: refresh this list from GitHub"), move || refresh()))
                    })
                },
            ))
    })
}

#[cfg(test)]
mod tests;
