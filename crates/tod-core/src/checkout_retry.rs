//! A run stopped because the node's checkout was unusable is retried by tod
//! once the checkout is healthy again (gap 208).
//!
//! A dangling gitdir, a detached HEAD, a refused lease or a lost registration
//! stops a local run `failed` with git's own words. tod heals those (gap 188,
//! `provision::heal_location`), but the stop stayed until a person pressed
//! Resume, hours later. The daemon's tick calls [`pass`]: for each local run
//! stopped `failed` with a **checkout-class** error ([`is_checkout_error`]; any
//! other failure is never touched) whose checkout now reports healthy, it starts
//! the run once and notes it in the node's Activity (the original error kept in
//! the note). Bounded: at most [`MAX_RETRIES`] retries per node, on a growing
//! gap ([`RetrySchedule`]); a checkout that stays broken ends with the user, and
//! the Activity says so once.
//!
//! Statistic that shows the fault sooner: stopped-failed nodes whose failure is
//! checkout-class and whose checkout is now healthy ([`due_nodes`]); it should
//! be zero after a tick.

use std::collections::HashMap;

use anyhow::Result;
use tod_store::fleet::FleetStore;
use tod_store::node_timeline::{KIND_NOTE, TimelineEntry};
use uuid::Uuid;

use crate::run_state::{LOCAL_WRITER, kind};

/// Retries per node before the stop is left to the user.
pub const MAX_RETRIES: u32 = 3;
/// The gap before the first retry; it doubles for each one after.
pub const FIRST_GAP_MS: i64 = 2 * 60 * 1000;
/// A node's count is forgotten once it has stayed out of a checkout failure
/// this long.
pub const FORGET_AFTER_MS: i64 = 60 * 60 * 1000;

/// Whether a failed run's error says the node's checkout (its worktree,
/// registration, HEAD or lease) was unusable, as opposed to the work failing.
/// Conservative: unrecognised text is not a checkout error.
pub fn is_checkout_error(error: &str) -> bool {
    let lower = error.to_lowercase();
    const NEEDLES: &[&str] = &[
        "gitfile does not point to a valid repository",
        "its worktree is broken",
        "on a detached head",
        "finding the node's checkout",
        "worktree registration",
        "the registration",
        "checked out in another worktree",
    ];
    // A read of the object store that raced another git's gc/repack (gap 211):
    // tod retries it itself, but one that outlasted that stops the run, and the
    // checkout is fine once the other git is done.
    // So does a read of a config another git was rewriting (ENG-3765).
    tod_sandbox::git_retry::is_transient_object_read_error(error)
        || tod_sandbox::git_retry::is_transient_config_read_error(error)
        || NEEDLES.iter().any(|n| lower.contains(n)) || (lower.contains("treehouse") && lower.contains("lease"))
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    retries: u32,
    next_at: i64,
    gave_up_noted: bool,
    gone_since: Option<i64>,
}

/// When each checkout-failed node may next be retried, and how often it has been.
#[derive(Debug, Default)]
pub struct RetrySchedule {
    nodes: HashMap<Uuid, Entry>,
}

enum Verdict {
    Wait,
    Retry(u32),
    GiveUp,
    GivenUp,
}

impl RetrySchedule {
    fn forget_gone(&mut self, failing: &[Uuid], now: i64) {
        self.nodes.retain(|n, e| {
            if failing.contains(n) {
                e.gone_since = None;
                return true;
            }
            let since = *e.gone_since.get_or_insert(now);
            now - since < FORGET_AFTER_MS
        });
    }

    fn verdict(&mut self, node: Uuid, now: i64) -> Verdict {
        let e = self.nodes.entry(node).or_insert(Entry { retries: 0, next_at: now, gave_up_noted: false, gone_since: None });
        if e.retries >= MAX_RETRIES {
            return if std::mem::replace(&mut e.gave_up_noted, true) { Verdict::GivenUp } else { Verdict::GiveUp };
        }
        if now < e.next_at {
            return Verdict::Wait;
        }
        Verdict::Retry(e.retries + 1)
    }

    /// A retry was made (the run was started): count it and back off.
    fn counted(&mut self, node: Uuid, now: i64) {
        if let Some(e) = self.nodes.get_mut(&node) {
            e.retries += 1;
            e.next_at = now + (FIRST_GAP_MS << e.retries);
        }
    }

    /// Looked at and not healthy (or the look failed): look again after the
    /// first gap, without spending a retry.
    fn not_ready(&mut self, node: Uuid, now: i64) {
        if let Some(e) = self.nodes.get_mut(&node) {
            e.next_at = now + FIRST_GAP_MS;
        }
    }
}

/// A local run stopped `failed` on a checkout-class error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutFailed {
    pub node: Uuid,
    pub error: String,
    pub since: i64,
}

/// Every local run stopped `failed` with a checkout-class error.
pub fn checkout_failed(fleet: &FleetStore) -> Result<Vec<CheckoutFailed>> {
    fleet.read(|conn| {
        Ok(tod_store::run_state::list_stopped(conn)?
            .into_iter()
            .filter(|r| r.reason_kind == kind::FAILED && r.writer == LOCAL_WRITER && is_checkout_error(&r.reason_text))
            .map(|r| CheckoutFailed { node: r.node_id, error: r.reason_text, since: r.since })
            .collect())
    })
}

/// The statistic: checkout-failed runs whose checkout `healthy` says is fine.
pub fn due_nodes(fleet: &FleetStore, healthy: &dyn Fn(Uuid) -> Result<bool>) -> Result<Vec<CheckoutFailed>> {
    let mut out = Vec::new();
    for f in checkout_failed(fleet)? {
        if healthy(f.node)? {
            out.push(f);
        }
    }
    Ok(out)
}

/// Whether `node`'s checkout is usable: its recorded worktree is mended when
/// git cannot read it ([`tod_store::fleet::provision::launch_cwd_if_made_checked`])
/// and then looked at. A node with nothing made yet is healthy (the next launch
/// makes it).
pub fn checkout_healthy(fleet: &FleetStore, node: Uuid) -> Result<bool> {
    match tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())? {
        None => Ok(true),
        Some(dir) => Ok(tod_store::fleet::worktree::worktree_health(&dir)? == tod_store::fleet::worktree::WorktreeHealth::Sound),
    }
}

fn note(fleet: &FleetStore, node: Uuid, title: String, failed: bool, detail: String) -> Result<()> {
    let state = fleet.get_node(&node.to_string())?.map(|n| n.lifecycle).unwrap_or_default();
    let entry = TimelineEntry::new(node, KIND_NOTE, &state, title, failed, detail);
    fleet.enqueue(tod_store::fleet::FleetMutation::RecordTimeline(Box::new(entry)))?;
    Ok(())
}

/// One daemon pass. `healthy` looks at a node's checkout (see
/// [`checkout_healthy`]); `resume` starts its run. Returns the nodes resumed.
/// A node whose check or start fails keeps its stop and counts the try, so a
/// persistent fault ends with the user.
pub fn pass(
    fleet: &FleetStore,
    schedule: &mut RetrySchedule,
    now: i64,
    healthy: &dyn Fn(Uuid) -> Result<bool>,
    resume: &mut dyn FnMut(Uuid) -> Result<()>,
) -> Result<Vec<Uuid>> {
    let failed = checkout_failed(fleet)?;
    let ids: Vec<Uuid> = failed.iter().map(|f| f.node).collect();
    schedule.forget_gone(&ids, now);
    let mut resumed = Vec::new();
    for f in failed {
        match schedule.verdict(f.node, now) {
            Verdict::Wait | Verdict::GivenUp => continue,
            Verdict::GiveUp => {
                note(
                    fleet,
                    f.node,
                    format!("Gave up retrying the run after {MAX_RETRIES} tries; it waits for you to resume it"),
                    true,
                    format!("The run stopped because its checkout was unusable, and it stopped that way again each time tod retried.\n\nOriginal error: {}", f.error),
                )?;
            }
            Verdict::Retry(attempt) => {
                let outcome = match healthy(f.node) {
                    Ok(true) => resume(f.node).map(|()| true),
                    Ok(false) => Ok(false),
                    Err(err) => Err(err),
                };
                match outcome {
                    Ok(true) => {
                        schedule.counted(f.node, now);
                        note(
                            fleet,
                            f.node,
                            format!("Resumed the run: its checkout is healthy again (retry {attempt} of {MAX_RETRIES})"),
                            false,
                            format!("The run had stopped because its checkout was unusable.\n\nOriginal error: {}", f.error),
                        )?;
                        resumed.push(f.node);
                    }
                    Ok(false) => {
                        schedule.not_ready(f.node, now);
                        tracing::info!(node = %f.node, "a run stopped on its checkout; the checkout is still not healthy");
                    }
                    Err(err) => {
                        // A failed start or look counts as a try: a persistent fault ends with the user.
                        schedule.counted(f.node, now);
                        tracing::warn!(node = %f.node, "could not retry a run stopped on its checkout: {err:#}");
                    }
                }
            }
        }
    }
    Ok(resumed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interview::test_support::fixture;
    use std::cell::Cell;

    fn stop(fx: &crate::interview::test_support::Fixture, error: &str) {
        let outcome = crate::autopilot::Outcome::Stopped { reason: format!("{}{error}", crate::autopilot::local::FAILED_PREFIX) };
        let draft = crate::run_state::for_outcome(&outcome, crate::run_state::Words::local());
        crate::run_state::record(&fx.fleet, fx.node, draft, LOCAL_WRITER).unwrap();
    }

    const DANGLING: &str = "finding the node's checkout: put /w/5/workspace on the node's branch: for-each-ref failed: fatal: gitfile does not point to a valid repository: /w/5/workspace/.git";

    #[test]
    fn classifies_only_checkout_errors() {
        assert!(is_checkout_error(DANGLING));
        assert!(is_checkout_error("the branch could not be pushed (after 5 of 5 tries): git rev-parse HEAD failed: fatal: gitfile does not point to a valid repository"));
        assert!(is_checkout_error("files for x: its worktree is on a detached HEAD"));
        assert!(is_checkout_error("git -C /w status failed: error: unable to open loose object 7f98: Permission denied"));
        assert!(is_checkout_error("read HEAD in submodule ui: git -C /w/ui rev-parse HEAD failed: fatal: unknown error occurred while reading the configuration files"));
        assert!(!is_checkout_error("the store is locked"));
        assert!(!is_checkout_error("GitHub could not be read: 502"));
        assert!(!is_checkout_error("the agent failed: rate limited"));
    }

    #[test]
    fn a_checkout_stop_is_resumed_once_healthy_noted_and_bounded() {
        let fx = fixture();
        stop(&fx, DANGLING);
        let mut sched = RetrySchedule::default();
        let healthy = Cell::new(false);
        let starts = Cell::new(0);
        let run = |sched: &mut RetrySchedule, now: i64| {
            pass(&fx.fleet, sched, now, &|_| Ok(healthy.get()), &mut |_| {
                starts.set(starts.get() + 1);
                Ok(())
            })
            .unwrap()
        };
        // Still broken: not resumed.
        assert!(run(&mut sched, 0).is_empty());
        assert_eq!(starts.get(), 0);
        // Healed: resumed once, with the original error kept in the Activity.
        healthy.set(true);
        let t = 10 * 60 * 1000;
        assert_eq!(run(&mut sched, t), [fx.node]);
        assert_eq!(starts.get(), 1);
        let notes = fx.fleet.read(|c| tod_store::node_timeline::TimelineRepo::new(c).list(fx.node)).unwrap();
        assert!(notes.iter().any(|n| n.title.starts_with("Resumed the run") && n.detail.contains("gitfile does not point")));
        // The run stops the same way again: wait out the gap, retry, then give up.
        let mut now = t;
        for _ in 0..10 {
            now += 24 * 60 * 60 * 1000;
            run(&mut sched, now);
        }
        assert_eq!(starts.get(), MAX_RETRIES as i32, "bounded");
        let notes = fx.fleet.read(|c| tod_store::node_timeline::TimelineRepo::new(c).list(fx.node)).unwrap();
        assert_eq!(notes.iter().filter(|n| n.title.starts_with("Gave up")).count(), 1, "said once");
        assert_eq!(checkout_failed(&fx.fleet).unwrap().len(), 1, "the stop is left with the user");
    }

    #[test]
    fn another_failure_class_is_never_resumed() {
        let fx = fixture();
        stop(&fx, "the store is locked");
        let mut sched = RetrySchedule::default();
        let resumed = pass(&fx.fleet, &mut sched, 0, &|_| Ok(true), &mut |_| panic!("must not resume")).unwrap();
        assert!(resumed.is_empty());
    }
}
