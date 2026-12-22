//! Confirming a change that removes worktrees or sandboxes (the "files impact"
//! dialog; `doc/redesign/task-setup.md`, "Changes that remove a task's files").
//!
//! A task's worktree or sandbox is made from its Files settings. A change that
//! would leave some made from settings that no longer apply (another location,
//! Files turned on or off, moving, deleting, removing one outright) first lists
//! every one it affects, then removes them, each branch pushed before it goes,
//! and only then makes the change. Uncommitted work blocks that: its row offers
//! Commit, Retry, Shell (the dialog stays open) and Discard.
//!
//! Use it from anywhere in a window through the one [`FilesImpact`] it holds:
//! work out the affected locations off the UI thread
//! (`provision::locations_affected_by`, `locations_in_subtree`,
//! `runner_operator::prepare_migration`), then [`FilesImpact::confirm`]. Its
//! `then` runs once they are all gone, at once when there are none, and never
//! when the user cancels.

use crate::{live::FleetAccess, settings::jobs, theme};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use tod_store::{
    TodPaths, TodSettings,
    fleet::{
        AffectedLocation, FleetStore, LocationState, open_shell_in_location,
        provision::{commit_location_changes, discard_location_changes, location_state, node_location, remove_location},
    },
};
use zgx::{
    compose::{View, button, column, component, div, modal, prelude::*, row, switch_or_none, text, text_signal},
    input::{EventPhase, InputEvent, Key},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// The most uncommitted files a row lists; the rest are counted.
const MAX_LINES: usize = 200;

/// What the dialog says and lists.
pub struct Ask {
    /// The worktrees and sandboxes the change would remove.
    pub affected: Vec<AffectedLocation>,
    /// A question: "Change this task's location?".
    pub title: String,
    /// Why they have to go.
    pub intro: String,
    /// The confirm button: "Remove and change".
    pub confirm: String,
}

/// How one listed location stands.
#[derive(Clone, Debug, PartialEq)]
enum RowState {
    Checking,
    Known(LocationState),
    /// Something is being done to it ("Committing…").
    Working(&'static str),
    /// A check, a fix or its removal failed: why.
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Quiet,
    Warning,
    Danger,
}

impl RowState {
    /// Whether nothing stops its removal.
    fn ready(&self) -> bool {
        matches!(self, Self::Known(LocationState::Clean | LocationState::Gone))
    }

    fn says(&self) -> (String, Tone) {
        match self {
            Self::Checking => ("Checking for uncommitted work…".into(), Tone::Quiet),
            Self::Working(what) => ((*what).into(), Tone::Quiet),
            Self::Known(LocationState::Clean) => {
                ("Nothing uncommitted: its branch is pushed, then it is removed.".into(), Tone::Quiet)
            }
            Self::Known(LocationState::Gone) => ("Already gone: only the record is removed.".into(), Tone::Quiet),
            Self::Known(LocationState::Busy(reason)) => (format!("{reason} Close it, then Retry."), Tone::Warning),
            Self::Known(LocationState::Dirty(lines)) => (
                format!("{} uncommitted {}:", lines.len(), if lines.len() == 1 { "change" } else { "changes" }),
                Tone::Warning,
            ),
            Self::Failed(why) => (why.clone(), Tone::Danger),
        }
    }

    /// Whether the fixes are offered at all, and whether there is work to
    /// commit or discard.
    fn fixes(&self) -> (bool, bool) {
        let dirty = matches!(self, Self::Known(LocationState::Dirty(_)));
        (dirty || matches!(self, Self::Known(LocationState::Busy(_)) | Self::Failed(_)), dirty)
    }

    fn lines(&self) -> &[String] {
        match self {
            Self::Known(LocationState::Dirty(lines)) => lines,
            _ => &[],
        }
    }
}

/// Whether every location can go now.
fn all_ready(rows: &[Row]) -> bool {
    rows.iter().all(|row| row.state.ready())
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    location: AffectedLocation,
    state: RowState,
}

/// What a row's button does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fix {
    Commit,
    Discard,
    Retry,
    Shell,
}

impl Fix {
    fn doing(self) -> &'static str {
        match self {
            Self::Commit => "Committing…",
            Self::Discard => "Discarding…",
            Self::Retry => "Checking for uncommitted work…",
            Self::Shell => "Opening a shell…",
        }
    }

    fn writes(self) -> Option<&'static str> {
        match self {
            Self::Commit => Some("Committing the changes"),
            Self::Discard => Some("Discarding the changes"),
            Self::Retry | Self::Shell => None,
        }
    }
}

struct Pending {
    ask: Ask,
    then: Box<dyn FnOnce()>,
}

/// The window's dialog. Cheap to clone; every clone is the same dialog.
#[derive(Clone)]
pub struct FilesImpact {
    access: FleetAccess,
    tasks: TaskSpawner,
    open: Signal<bool>,
    /// Title, intro and confirm label of what is shown.
    words: Signal<Option<(String, String, String)>>,
    rows: Signal<Vec<Row>>,
    /// Where the removal is, while it runs.
    removing: Signal<Option<String>>,
    error: Signal<String>,
    /// Counts the asks shown, so work started for one never changes another.
    turn: Rc<std::cell::Cell<u64>>,
    then: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
    /// Asked while one was showing: shown after it.
    waiting: Rc<RefCell<VecDeque<Pending>>>,
}

fn check(fleet: &FleetStore, paths: &TodPaths, node: &str) -> Result<LocationState, String> {
    // Removed already (a removal that stopped at a later one): nothing is left to do.
    if node_location(fleet, node).map_err(|error| format!("{error:#}"))?.is_none() {
        return Ok(LocationState::Gone);
    }
    location_state(fleet, paths, node).map_err(|error| format!("{error:#}"))
}

fn settings(paths: &TodPaths) -> Result<TodSettings, String> {
    TodSettings::load(paths).map_err(|error| format!("Could not read the settings. {error:#}"))
}

impl FilesImpact {
    pub fn new(cx: &WindowContext, access: FleetAccess) -> Self {
        Self {
            access,
            tasks: cx.tasks.clone(),
            open: cx.ui.signal(false),
            words: cx.ui.signal(None),
            rows: cx.ui.signal(Vec::new()),
            removing: cx.ui.signal(None),
            error: cx.ui.signal(String::new()),
            turn: Rc::default(),
            then: Rc::default(),
            waiting: Rc::default(),
        }
    }

    /// Run `then` now when nothing is affected; otherwise show what would be
    /// removed, and run it only once it all is. Call it on the UI thread.
    pub fn confirm(&self, ask: Ask, then: impl FnOnce() + 'static) {
        if ask.affected.is_empty() {
            return then();
        }
        let pending = Pending { ask, then: Box::new(then) };
        if self.open.with_untracked(|open| *open) {
            self.waiting.borrow_mut().push_back(pending);
            return;
        }
        self.show(pending);
    }

    fn show(&self, Pending { ask, then }: Pending) {
        self.turn.set(self.turn.get() + 1);
        self.then.replace(Some(then));
        self.rows.set(ask.affected.into_iter().map(|location| Row { location, state: RowState::Checking }).collect());
        self.words.set(Some((ask.title, ask.intro, ask.confirm)));
        self.error.set(String::new());
        self.removing.set(None);
        self.open.set(true);
        self.recheck();
    }

    /// Close it and show what waited, if anything did.
    fn close(&self) {
        self.turn.set(self.turn.get() + 1);
        self.then.replace(None);
        self.open.set(false);
        self.words.set(None);
        self.rows.set(Vec::new());
        self.removing.set(None);
        self.error.set(String::new());
        let next = self.waiting.borrow_mut().pop_front();
        if let Some(next) = next {
            self.show(next);
        }
    }

    /// Leave everything as it is. Not while the removal runs.
    fn cancel(&self) {
        if self.removing.with_untracked(Option::is_none) {
            self.close();
        }
    }

    fn set_row(&self, turn: u64, node: &str, state: RowState) {
        if self.turn.get() != turn {
            return;
        }
        self.rows.update(|rows| {
            if let Some(row) = rows.iter_mut().find(|row| row.location.node_id == node) {
                row.state = state;
            }
        });
    }

    fn recheck(&self) {
        let nodes: Vec<String> = self.rows.with_untracked(|rows| rows.iter().map(|row| row.location.node_id.clone()).collect());
        for node in nodes {
            self.fix(&node, Fix::Retry);
        }
    }

    /// Run a row's button off the UI thread, then check the row again.
    fn fix(&self, node: &str, fix: Fix) {
        let turn = self.turn.get();
        if let Some(refused) = fix.writes().and_then(|what| crate::live::refuse_write(what).err()) {
            self.error.set(refused);
            return;
        }
        self.set_row(turn, node, if fix == Fix::Retry { RowState::Checking } else { RowState::Working(fix.doing()) });
        let (access, me, id, done) = (self.access.clone(), self.clone(), node.to_string(), node.to_string());
        jobs::run(
            &self.tasks,
            move || {
                access.run(|fleet, root| {
                    let paths = TodPaths::at(root);
                    match fix {
                        Fix::Commit => commit_location_changes(fleet, &id).map_err(|error| format!("Could not commit. {error:#}"))?,
                        Fix::Discard => discard_location_changes(fleet, &id).map_err(|error| format!("Could not discard. {error:#}"))?,
                        Fix::Shell => {
                            open_shell_in_location(fleet, &paths, &settings(&paths)?, &id)
                                .map_err(|error| format!("Could not open a shell. {error:#}"))?;
                        }
                        Fix::Retry => {}
                    }
                    check(fleet, &paths, &id)
                })
            },
            move |result| {
                me.set_row(turn, &done, match result {
                    Ok(state) => RowState::Known(state),
                    Err(why) => RowState::Failed(why),
                });
            },
        );
    }

    /// Remove every listed location, then make the change.
    fn remove(&self) {
        if self.removing.with_untracked(Option::is_some) || !self.rows.with_untracked(|rows| all_ready(rows)) {
            return;
        }
        if let Err(refused) = crate::live::refuse_write("Removing a task’s files") {
            self.error.set(refused);
            return;
        }
        self.error.set(String::new());
        self.removing.set(Some("Starting…".into()));
        let targets: Vec<(String, String)> = self
            .rows
            .with_untracked(|rows| rows.iter().map(|row| (row.location.node_id.clone(), row.location.node_title.clone())).collect());
        let (access, me, said) = (self.access.clone(), self.clone(), self.clone());
        jobs::run_progress(
            &self.tasks,
            move |progress| {
                access.run(|fleet, root| {
                    let paths = TodPaths::at(root);
                    let settings = settings(&paths)?;
                    for (node, title) in &targets {
                        progress(&format!("{title}: pushing its branch…"));
                        remove_location(fleet, &paths, &settings, node, &mut |step| progress(&format!("{title}: {step}")))
                            .map_err(|error| format!("Could not remove {title}’s files. {error:#}"))?;
                    }
                    Ok(())
                })
            },
            move |line| {
                said.removing.set(Some(line));
            },
            move |result| match result {
                Ok(()) => {
                    let then = me.then.take();
                    me.close();
                    if let Some(then) = then {
                        then();
                    }
                }
                Err(why) => {
                    me.removing.set(None);
                    me.error.set(why);
                    me.recheck();
                }
            },
        );
    }

    /// The dialog, mounted once in the window's root.
    pub fn view(&self) -> View {
        let (keys, backdrop) = (self.clone(), self.open.clone());
        let (words, body) = (self.words.clone(), self.clone());
        div()
            .absolute()
            .top(0.)
            .left(0.)
            .right(0.)
            .bottom(0.)
            .pointer_events(false)
            .child(
                div().id("files-impact-backdrop").absolute().top(0.).left(0.).right(0.).bottom(0.).bg(tok::BACKDROP).pointer_events(false)
                    .reactive_style(move || if backdrop.get() { Styles::new() } else { Styles::new().hidden() }),
            )
            .child(
                modal("Remove files?", self.open.clone())
                    .id("files-impact")
                    .w(560.)
                    .p(16.)
                    .rounded(theme::RADIUS_LG)
                    .bg(tok::MENU_BG)
                    .border(1.)
                    .border_color(tok::BORDER_STRONG)
                    .text_color(tok::TEXT_PRIMARY)
                    .font_family("Geist")
                    // The panel holds focus: Enter never commits, discards or removes by accident.
                    .autofocus(false)
                    .dismiss_on_backdrop(false)
                    .on_event(move |event| {
                        if event.phase != EventPhase::Bubble && matches!(&event.event, InputEvent::KeyDown { key: Key::Escape, .. }) {
                            keys.cancel();
                            event.prevent_default();
                            event.stop_propagation();
                        }
                    })
                    .child(switch_or_none(move || words.get(), move |words, _| {
                        words.map(|(title, intro, confirm)| body.body(title, intro, confirm))
                    })),
            )
    }

    fn body(&self, title: String, intro: String, confirm: String) -> View {
        let list = self.clone();
        let rows = component(move |cx| {
            let (rows, me) = (list.rows.clone(), list.clone());
            crate::list::rows(
                &cx.runtime(),
                move || rows.with(|rows| rows.iter().enumerate().map(|(i, row)| (row.location.node_id.clone(), (i, row.clone()))).collect()),
                move |_, (index, row)| me.row(index, row),
            )
            .flex_col()
            .w_full()
            .pr(20.)
            .gap(10.)
        });
        let (watch, failed) = (self.removing.clone(), self.error.clone());
        let (cancel, remove) = (self.clone(), self.clone());
        let (cancel_off, remove_off, remove_rows) = (self.removing.clone(), self.removing.clone(), self.rows.clone());
        column()
            .w_full()
            .gap(10.)
            .child(text(title).id("files-impact-title").text_size(theme::TEXT_MD).font_weight(600))
            .child(text(intro).id("files-impact-intro").w_full().text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
            .child(scrolled(380., rows))
            .child(switch_or_none(move || failed.get(), |why, _| {
                (!why.is_empty()).then(|| {
                    text(why).id("files-impact-error").w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::DANGER)
                })
            }))
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .items_center()
                    .child(
                        text_signal(move || watch.get().unwrap_or_default())
                            .id("files-impact-progress")
                            .grow()
                            .min_w(0.)
                            .text_wrap(true)
                            .text_size(theme::TEXT_SM)
                            .text_color(tok::TEXT_SECONDARY),
                    )
                    .child(small("files-impact-cancel", "Cancel", move || cancel.cancel()).disabled_when(move || cancel_off.with(Option::is_some)))
                    .child(
                        small("files-impact-confirm", &confirm, move || remove.remove())
                            .text_color(tok::DANGER)
                            .disabled_when(move || remove_off.with(Option::is_some) || !remove_rows.with(|rows| all_ready(rows))),
                    ),
            )
            .into()
    }

    fn row(&self, index: usize, Row { location, state }: Row) -> View {
        let (says, tone) = state.says();
        let (fixable, dirty) = state.fixes();
        let mut out = column()
            .w_full()
            .p(10.)
            .gap(4.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .child(text(location.node_title.clone()).id(format!("files-impact-task-{index}")).selectable(true).text_wrap(true).text_size(theme::TEXT_SM).font_weight(600))
            .child(text(location.location.describe()).selectable(true).text_wrap(true).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY))
            .child(
                text(says).id(format!("files-impact-state-{index}")).selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(match tone {
                    Tone::Quiet => tok::TEXT_SECONDARY,
                    Tone::Warning => tok::WARNING,
                    Tone::Danger => tok::DANGER,
                }),
            );
        let lines = state.lines();
        if !lines.is_empty() {
            let mut shown = lines.iter().take(MAX_LINES).cloned().collect::<Vec<_>>().join("\n");
            if lines.len() > MAX_LINES {
                shown.push_str(&format!("\n… and {} more", lines.len() - MAX_LINES));
            }
            out = out.child(
                text(shown).id(format!("files-impact-lines-{index}")).selectable(true).text_wrap(true).font_family("Geist Mono").text_size(theme::TEXT_XS),
            );
        }
        if fixable {
            let mut buttons = row().gap(6.).mt(4.);
            for (fix, id, label, on) in [
                (Fix::Commit, "commit", "Commit", dirty),
                (Fix::Retry, "retry", "Retry", true),
                (Fix::Shell, "shell", "Shell", true),
                (Fix::Discard, "discard", "Discard", dirty),
            ] {
                let (me, node, busy) = (self.clone(), location.node_id.clone(), self.removing.clone());
                buttons = buttons.child(
                    small(&format!("files-impact-{id}-{index}"), label, move || me.fix(&node, fix))
                        .accessible_label(format!("{label}: {}", location.node_title))
                        .disabled_when(move || !on || busy.with(Option::is_some)),
                );
            }
            out = out.child(buttons);
        }
        out.into()
    }
}

/// `child`, scrolling once it is taller than `most`.
fn scrolled(most: f32, child: View) -> View {
    component(move |cx| crate::list::scrolled(cx.runtime().signal(0.)).w_full().max_h(most).child(child))
}

fn small(id: &str, label: &str, click: impl Fn() + 'static) -> View {
    button()
        .id(id.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .shrink_0()
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .disabled_style(|style| style.opacity(0.45))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(click)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::fleet::FilesLocation;

    fn row(state: RowState) -> Row {
        let location = FilesLocation {
            node_id: "n".into(),
            source_node_id: "n".into(),
            recipe: String::new(),
            repo: None,
            container: None,
            worktree_path: Some("/w".into()),
            worktree_lease_id: None,
            worktree_lease_holder: None,
            sandbox: None,
            created_at: 0,
        };
        Row { location: AffectedLocation { node_id: "n".into(), node_title: "Task".into(), location }, state }
    }

    #[test]
    fn only_clean_or_gone_locations_can_be_removed() {
        assert!(all_ready(&[row(RowState::Known(LocationState::Clean)), row(RowState::Known(LocationState::Gone))]));
        for stops in [
            RowState::Checking,
            RowState::Working("Committing…"),
            RowState::Failed("no".into()),
            RowState::Known(LocationState::Busy("A shell is open.".into())),
            RowState::Known(LocationState::Dirty(vec![" M a".into()])),
        ] {
            assert!(!all_ready(&[row(RowState::Known(LocationState::Clean)), row(stops.clone())]), "{stops:?}");
        }
    }

    #[test]
    fn fixes_are_offered_where_something_stops_it_and_commit_only_with_changes() {
        assert_eq!(RowState::Known(LocationState::Dirty(vec!["?? a".into()])).fixes(), (true, true));
        assert_eq!(RowState::Known(LocationState::Busy("A shell is open.".into())).fixes(), (true, false));
        assert_eq!(RowState::Failed("git failed".into()).fixes(), (true, false));
        for none in [RowState::Checking, RowState::Working("…"), RowState::Known(LocationState::Clean), RowState::Known(LocationState::Gone)] {
            assert_eq!(none.fixes(), (false, false), "{none:?}");
        }
    }

    #[test]
    fn a_row_says_what_stops_it() {
        assert_eq!(RowState::Known(LocationState::Dirty(vec!["?? a".into()])).says().0, "1 uncommitted change:");
        assert_eq!(RowState::Known(LocationState::Dirty(vec!["?? a".into(), " M b".into()])).says().0, "2 uncommitted changes:");
        let (busy, tone) = RowState::Known(LocationState::Busy("A shell is open.".into())).says();
        assert_eq!((busy.as_str(), tone), ("A shell is open. Close it, then Retry.", Tone::Warning));
        assert_eq!(RowState::Failed("git failed".into()).says(), ("git failed".into(), Tone::Danger));
    }
}
