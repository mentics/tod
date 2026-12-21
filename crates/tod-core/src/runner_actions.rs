//! A task's runner menu for a person at a screen (`doc/runner-menu/design.md`,
//! `doc/redesign/panel-types.md`): what is offered now, what a choice that
//! needs confirming would do, and doing it, in the app's words.
//!
//! The rules and the work are [`crate::runner_operator`]'s, which `tod-cli
//! runner` and the Shepherd use; this adds what a dialog needs. Three things
//! differ from the command line:
//!
//! - **No Pause.** A task is deferred for a time, never paused for good, so
//!   while a run is active the button is Stop now, and Defer
//!   ([`crate::defer`]) is offered where the task is waiting on the user.
//! - **Confirmation.** [`confirm`] says what Migrate, Reset environment and
//!   the two deletes would remove, before anything is touched.
//! - **Stop first.** A confirmed Migrate or delete of a running task stops
//!   the run, waits for it to end, then goes on ([`act`]).
//!
//! Everything here reads the store, git or the network: never on a UI thread.

use crate::cloud_jobs;
use crate::defer::{self, DeferFor};
use crate::runner_menu::{Place, RunState, RunnerAction};
use crate::runner_operator::{self as operator, Ctx, Done, Gathered, Options, Verb, Who};
use anyhow::{Context, Result, bail};
use std::time::Duration;
use tod_store::fleet::provision::{self, AffectedLocation};
use tod_store::fleet::{FilesPlace, LocationState};
use uuid::Uuid;

/// One entry of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub verb: Verb,
    pub label: &'static str,
    /// It is confirmed first, with its impact shown ([`confirm`]).
    pub confirms: bool,
}

impl Offer {
    fn of(action: RunnerAction) -> Self {
        let verb = Verb::of(action);
        Self { verb, label: action.label(), confirms: confirms(verb) }
    }
}

/// Whether `verb` is confirmed first: it removes the task's files or sets its
/// environment up again.
pub fn confirms(verb: Verb) -> bool {
    matches!(verb, Verb::Migrate | Verb::ResetEnvironment | Verb::DeleteSandbox | Verb::DeleteSandboxAnyway)
}

/// A location the task can be moved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub about: String,
    /// The task is here: shown, and not a choice.
    pub current: bool,
}

/// Whether the task can be deferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deferring {
    /// It is not waiting on the user.
    No,
    Offered,
    /// Deferred until then (ms since the epoch); `None` for one the old app
    /// deferred with no end.
    Until(Option<i64>),
}

/// What the runner menu of one task shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    /// "running", "stopped", … ([`operator::run_state_text`]).
    pub run: String,
    pub active: bool,
    /// Where its files, and so its work, are.
    pub runs_on: String,
    /// The button itself, when it has an action.
    pub default: Option<Offer>,
    /// The rest, in order; never the default again.
    pub entries: Vec<Offer>,
    /// The locations Migrate to… lists, when it is offered.
    pub locations: Vec<Target>,
    pub deferring: Deferring,
}

impl Board {
    /// The default and the entries.
    pub fn offers(&self) -> impl Iterator<Item = &Offer> {
        self.default.iter().chain(&self.entries)
    }
}

/// How long a deferral may last: every preset with an end.
pub fn defer_choices() -> Vec<DeferFor> {
    DeferFor::PRESETS.into_iter().filter(|how| *how != DeferFor::UntilReturned).collect()
}

fn offered(g: &Gathered) -> (Option<RunnerAction>, Vec<RunnerAction>) {
    let mut default = g.actions.default;
    let mut entries = g.actions.menu.clone();
    if default == Some(RunnerAction::Pause) {
        default = Some(RunnerAction::StopNow);
        entries.retain(|a| *a != RunnerAction::StopNow);
    }
    (default, entries)
}

/// What `node`'s runner menu offers now.
pub fn board(ctx: &Ctx, node: Uuid) -> Result<Board> {
    let g = operator::gather(ctx, node)?;
    let (default, entries) = offered(&g);
    let locations = if entries.contains(&RunnerAction::MigrateTo) {
        let current = g.facts.current_location.as_deref();
        let target = |p: &FilesPlace| Target {
            id: p.id.clone(),
            name: p.name.clone(),
            about: p.describe(),
            current: Some(p.id.as_str()) == current,
        };
        g.facts.locations.iter().map(target).collect()
    } else {
        Vec::new()
    };
    let deferring = match &g.standing {
        Some(s) if s.on_you() => Deferring::Offered,
        Some(s) => s.deferred.map_or(Deferring::No, |d| Deferring::Until(d.until)),
        None => Deferring::No,
    };
    Ok(Board {
        run: operator::run_state_text(g.inputs.run),
        active: active(&g),
        runs_on: g.facts.place_text.clone(),
        default: default.map(Offer::of),
        entries: entries.into_iter().map(Offer::of).collect(),
        locations,
        deferring,
    })
}

fn active(g: &Gathered) -> bool {
    matches!(g.inputs.run, RunState::Active { .. } | RunState::HandTurn)
}

/// A choice of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Run {
        verb: Verb,
        /// Migrate: the location's id.
        location: Option<String>,
        /// The user confirmed that an active run is stopped first.
        stop: bool,
    },
    Defer(DeferFor),
    BringBack,
}

/// What the user confirms before anything is touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub question: String,
    /// What it does, a sentence each.
    pub impact: Vec<String>,
    /// The confirming button.
    pub apply: &'static str,
    /// The run is active, so confirming stops it first: goes back in
    /// [`Act::Run`].
    pub stop: bool,
}

fn ensure_offered(g: &Gathered, verb: Verb) -> Result<()> {
    let (default, entries) = offered(g);
    let action = verb.action();
    if default == Some(action) || entries.contains(&action) {
        return Ok(());
    }
    if verb == Verb::Migrate && g.inputs.has_children {
        bail!("Migrate to… is not offered: a task that has children cannot be moved.");
    }
    let labels: Vec<&str> = default.iter().chain(&entries).map(|a| a.label()).collect();
    bail!(
        "{} is not offered for this task now: its run is {}. Its menu offers {}.",
        action.label(),
        operator::run_state_text(g.inputs.run),
        if labels.is_empty() { "nothing".to_string() } else { labels.join(", ") }
    )
}

/// The impact of a verb that [`confirms`], or why it cannot be done. Changes
/// nothing. `location` is the id Migrate goes to.
pub fn confirm(ctx: &Ctx, node: Uuid, verb: Verb, location: Option<&str>) -> Result<Confirm> {
    let g = operator::gather(ctx, node)?;
    ensure_offered(&g, verb)?;
    let stop = active(&g);
    let mut impact = Vec::new();
    let (question, apply) = match verb {
        Verb::Migrate => {
            let (place, affected) = migration(ctx, node, &g, location)?;
            if stop {
                impact.push("Its run is stopped first: the turn in flight is cancelled.".to_string());
            } else {
                refuse_unready(ctx, &affected)?;
            }
            for a in &affected {
                impact.push(format!(
                    "{}’s files in {} are removed. The branch is pushed first; files git ignores are lost.",
                    a.node_title,
                    a.location.describe()
                ));
            }
            if affected.is_empty() {
                impact.push("No files are removed: the task has none of its own to leave behind.".to_string());
            }
            impact.push(format!("Its files next come from {}, as {}.", place.name, place.describe()));
            impact.push("Its agent sessions are kept. Nothing is started.".to_string());
            let apply = match (stop, affected.is_empty()) {
                (true, _) => "Stop and migrate",
                (false, false) => "Remove and migrate",
                (false, true) => "Migrate",
            };
            (format!("Migrate this task to {}?", place.name), apply)
        }
        Verb::ResetEnvironment => {
            if stop {
                bail!("This task is running. Stop it, then reset its environment.");
            }
            match provision::stale_location_of(ctx.fleet, &node.to_string())? {
                Some(stale) => impact.push(format!(
                    "Its {} was made from Files settings that have since changed, so it is removed: uncommitted work \
                     is committed on its branch and the branch is pushed first. The next run makes a fresh one.",
                    stale.describe()
                )),
                None => impact.push("Nothing is deleted.".to_string()),
            }
            impact.push(match g.inputs.place {
                Place::Sandbox { exists: true } => {
                    format!("The {}, its credentials, its branch and its supervisor are set up again.", g.facts.place_text)
                }
                Place::Sandbox { exists: false } => "It has no sandbox yet, so one is made.".to_string(),
                _ => "Its branch, submodules and tod-cli in the dev container are set up again.".to_string(),
            });
            ("Reset this task’s environment?".to_string(), "Reset environment")
        }
        Verb::DeleteSandbox | Verb::DeleteSandboxAnyway => {
            if stop {
                impact.push("Its run is stopped first: the turn in flight is cancelled.".to_string());
            }
            if verb == Verb::DeleteSandbox {
                impact.push(format!(
                    "The {} is deleted. Its uncommitted work is saved first and comes back when a sandbox is next made.",
                    g.facts.place_text
                ));
            } else {
                impact.push(format!(
                    "The {} is deleted with everything in it. Uncommitted work and commits that were not pushed are \
                     lost and cannot be brought back.",
                    g.facts.place_text
                ));
            }
            impact.push("Starting the task again makes a new one.".to_string());
            let question = match verb {
                Verb::DeleteSandbox => "Delete this task’s sandbox?",
                _ => "Delete this task’s sandbox without saving its work?",
            };
            (question.to_string(), if stop { "Stop and delete" } else { "Delete sandbox" })
        }
        other => bail!("{} is not confirmed: it runs at once.", other.action().label()),
    };
    Ok(Confirm { question, impact, apply, stop })
}

/// Where Migrate goes and what it removes, or why it cannot.
fn migration(ctx: &Ctx, node: Uuid, g: &Gathered, location: Option<&str>) -> Result<(FilesPlace, Vec<AffectedLocation>)> {
    let wanted = location.context("Choose the location to migrate to.")?;
    let place = g
        .facts
        .locations
        .iter()
        .find(|p| p.id == wanted)
        .context("That location was deleted. Open the menu again to choose another.")?;
    let id = node.to_string();
    if Some(place.id.as_str()) == g.facts.current_location.as_deref() {
        match provision::stale_location_of(ctx.fleet, &id)? {
            Some(stale) => bail!(
                "This task is already in {}, but its {} was made from Files settings that have since changed. Choose \
                 Reset environment, which removes it and makes a fresh one.",
                place.name,
                stale.describe()
            ),
            None => bail!("This task is already in {}.", place.name),
        }
    }
    let affected = tod_store::fleet::places::migrate_impact(ctx.fleet, &id, &place.id)?;
    Ok((place.clone(), affected))
}

/// Refuses files that cannot be removed as they are, naming where they are.
fn refuse_unready(ctx: &Ctx, affected: &[AffectedLocation]) -> Result<()> {
    let paths = tod_store::TodPaths::at(ctx.root);
    for a in affected {
        let place = a.location.describe();
        let state = provision::location_state(ctx.fleet, &paths, &a.node_id)
            .with_context(|| format!("Could not check {}’s files in {place}", a.node_title))?;
        match state {
            LocationState::Clean | LocationState::Gone => {}
            LocationState::Busy(why) => bail!("{}’s files in {place} are in use: {why}", a.node_title),
            LocationState::Dirty(lines) => {
                let more = lines.len().saturating_sub(3);
                bail!(
                    "{}’s files in {place} have uncommitted changes: {}{}. Commit or discard them there, then try again. \
                     Nothing was changed.",
                    a.node_title,
                    lines.iter().take(3).map(|l| l.trim()).collect::<Vec<_>>().join("; "),
                    if more > 0 { format!("; and {more} more") } else { String::new() }
                );
            }
        }
    }
    Ok(())
}

/// How long a stopped run has to end, and how often it is looked at.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    poll: Duration,
    local: Duration,
    /// A supervisor's heartbeat goes stale by itself after this.
    supervised: Duration,
}

const BOUNDS: Bounds = Bounds {
    poll: Duration::from_secs(1),
    local: Duration::from_secs(30),
    supervised: Duration::from_millis(tod_store::cloud_activity::STALE_AFTER_MS as u64 + 5_000),
};

/// Do `act` on `node`, as `who`. A verb that [`confirms`] is checked again
/// first: what the user confirmed may have changed since.
pub fn act(ctx: &Ctx, node: Uuid, act: &Act, who: &Who, progress: &mut dyn FnMut(&str)) -> Result<Done> {
    act_within(ctx, node, act, who, progress, BOUNDS)
}

fn act_within(
    ctx: &Ctx,
    node: Uuid,
    act: &Act,
    who: &Who,
    progress: &mut dyn FnMut(&str),
    bounds: Bounds,
) -> Result<Done> {
    let done = |message: String| Done { message, failed: false };
    match act {
        Act::Defer(how) => {
            if *how == DeferFor::UntilReturned {
                bail!("Choose how long to defer this task for.");
            }
            let standing = crate::next_actor::compute(ctx.fleet, ctx.root)?.remove(&node);
            if !standing.is_some_and(|s| s.on_you() || s.deferred.is_some()) {
                bail!("This task is not waiting on you, so there is nothing to defer.");
            }
            defer::defer(ctx.fleet, node, *how)?;
            ctx.fleet.writer().flush().context("Could not defer the task")?;
            Ok(done(format!("Deferred: {}.", how.label().to_lowercase())))
        }
        Act::BringBack => {
            defer::undefer(ctx.fleet, node)?;
            ctx.fleet.writer().flush().context("Could not bring the task back")?;
            Ok(done("Brought back: it is on your list again.".to_string()))
        }
        Act::Run { verb: Verb::Pause, .. } => bail!("A task is not paused for good: defer it, or stop its run."),
        Act::Run { verb, location, stop } => run(ctx, node, *verb, location.as_deref(), *stop, who, progress, bounds),
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    ctx: &Ctx,
    node: Uuid,
    verb: Verb,
    location: Option<&str>,
    stop: bool,
    who: &Who,
    progress: &mut dyn FnMut(&str),
    bounds: Bounds,
) -> Result<Done> {
    let g = operator::gather(ctx, node)?;
    ensure_offered(&g, verb)?;
    if confirms(verb) && active(&g) && !stop {
        bail!("This task started running since you were asked. Nothing was changed; choose {} again.", verb.action().label());
    }
    let mut place_name = String::new();
    if verb == Verb::Migrate {
        let (place, _) = migration(ctx, node, &g, location)?;
        if active(&g) {
            progress("Stopping the run…");
            operator::perform(ctx, node, Verb::StopNow, &Options::default(), who, progress)?;
            wait_for_end(ctx, node, bounds)?;
        }
        let g = operator::gather(ctx, node)?;
        let (_, affected) = migration(ctx, node, &g, location)?;
        refuse_unready(ctx, &affected)?;
        place_name = place.name;
    }
    if verb == Verb::ResetEnvironment && active(&g) {
        bail!("This task is running. Stop it, then reset its environment.");
    }
    let options = Options { location: location.map(str::to_string), stop, ..Options::default() };
    let done = operator::perform(ctx, node, verb, &options, who, progress)?;
    if verb == Verb::Migrate {
        return Ok(Done { message: format!("Migrated to {place_name}. Nothing was started."), ..done });
    }
    Ok(done)
}

/// Waits for a run that was asked to stop. One that does not end in time is an
/// error, and nothing else was done.
fn wait_for_end(ctx: &Ctx, node: Uuid, bounds: Bounds) -> Result<()> {
    let started = std::time::Instant::now();
    loop {
        let g = operator::gather(ctx, node)?;
        if !active(&g) {
            return Ok(());
        }
        let within = if g.inputs.supervised { bounds.supervised } else { bounds.local };
        if started.elapsed() >= within {
            bail!(
                "The run was asked to stop but had not ended after {} seconds, so nothing else was done. Try again \
                 once it has stopped.",
                within.as_secs()
            );
        }
        std::thread::sleep(bounds.poll);
        if g.inputs.supervised {
            // The supervisor's report reaches this machine through a sync.
            cloud_jobs::sync_now(ctx.fleet, ctx.root, None).map_err(anyhow::Error::msg)?;
        }
    }
}

#[cfg(test)]
#[path = "runner_actions_tests.rs"]
mod tests;
