//! The Shepherd (`doc/redesign/supervision.md`, REQ-SHEPHERD-01): gets
//! stalled tasks moving again. `tod-agentd` runs [`pass`] on its tick while
//! the Shepherd is on and not paused (`tod_store::shepherd`), so it goes on
//! with the app closed.
//!
//! Everything here is deterministic; no model runs. A task is **stalled**
//! when `crate::supervision` says so (failed, stopped, or never started; never
//! a request, a ready draft, a deferral, or someone else's turn). Each pass:
//!
//! 1. Takes every stalled task it does not hold into **Up next**, with why.
//! 2. Follows the tasks it holds: one that finished is **Finished**; one now
//!    waiting on the user is **Handed to you**; one working or waiting on
//!    others is **Moving again**; one that stalled again after the Shepherd
//!    moved it is handed to the user (one try per hold).
//! 3. Moves up to the user's "tasks at once" from Up next, the user's "next"
//!    first, by the runner menu's own action: Start a task never started,
//!    Resume a failed or stopped one. A run stopped by its spending budget is
//!    the user's (renewing a budget spends money), and so is a task that
//!    spent more than the day's limit: both are handed over.
//!
//! Handing over files one request on the task (protocol [`PROTOCOL`]), which
//! Resolve blockers shows, and records a lesson (`lessons`, source
//! `shepherd`) so the self-improvement process can make tod handle the case
//! itself. Answering the request gives the task back, has it wait for that
//! fix to tod (**Waiting for a fix to tod**: back Up next once a lesson of
//! its is applied, handed over again if they are all declined), or leaves it
//! to the user.

use std::collections::HashMap;

use anyhow::Result;
use tod_store::decisions::{DECISION_PENDING, DECISION_WITHDRAWN, DecisionRepo, NewDecision, REASON_BROKEN};
use tod_store::interview::InterviewCommand;
use tod_store::shepherd::{self as store, FINISHED, HANDED, LEFT, MOVING, Op, Task, UP_NEXT, WAITING_FIX};
use uuid::Uuid;

use crate::next_actor::{NextActor, NodeStanding, YouReason};
use crate::runner_operator::{Ctx, Options, Verb, Who};
use crate::supervision::{Stall, Supervision};

/// The protocol of the request the Shepherd files when it hands a task over.
pub const PROTOCOL: &str = "shepherd";
/// The actor the daemon's Shepherd writes as.
pub const ACTOR: &str = store::DAEMON_ACTOR;
/// How many times it gets a task moving before it hands it to the user.
pub const TRIES: i64 = 1;

pub const GIVE_BACK: &str = "Give it back to the Shepherd";
/// An option of requests filed by older builds: tod waits for a fix by itself now.
const WAIT_FOR_FIX: &str = "Wait for a fix to tod";
pub const LEAVE_TO_ME: &str = "Leave it to me";

/// What a diagnosis run records when its session recorded nothing.
pub const NO_CAUSE: &str = "The diagnosis session recorded no cause.";
/// How many diagnoses a stall gets before it is handed over without a cause.
pub const DIAGNOSES: i64 = 2;
/// How long the task a new build is tried on must work, in the lifecycle state
/// it stalled in, before the problem counts as gone.
pub const TRIAL_MS: i64 = 30 * 60 * 1000;

/// The running build of tod: its commit, then its source stamp. A problem in
/// tod is tried again only when this changes.
pub fn build() -> String {
    let build = crate::build_info::get();
    let commit: String = build.git_commit.chars().take(9).collect();
    format!("{commit} {}", build.agentd_stamp)
}

/// The step of a task whose run is in progress.
const RUNNING: &str = "Working";

/// What the pass knows beyond each task's standing.
#[derive(Debug, Default, Clone)]
pub struct Limits {
    /// Most tasks it moves at once.
    pub slots: usize,
    /// Tasks that spent more than the day's limit, with what they spent.
    pub over: HashMap<Uuid, String>,
    /// Tasks waiting for a fix to tod that was declined.
    pub declined: std::collections::HashSet<Uuid>,
    /// Handed-over tasks whose request was withdrawn (a new build may have
    /// removed its cause): nothing asks the user any more.
    pub withdrawn: std::collections::HashSet<Uuid>,
    /// The running build ([`build`]).
    pub build: String,
    /// The lifecycle state of each task a new build is tried on.
    pub phases: HashMap<Uuid, String>,
    /// Now (ms): a diagnosis owed longer than [`DIAGNOSIS_WAIT_MS`] is given up.
    pub now: i64,
    /// Tasks whose run is in progress, whatever their standing says: never
    /// stalled, so never taken, moved or handed over.
    pub running: std::collections::HashSet<Uuid>,
    /// The tasks its source collection selects; `None` takes every stalled task.
    pub scope: Option<std::collections::HashSet<Uuid>>,
}

/// How long a diagnosis may take before the task is handed over without one.
pub const DIAGNOSIS_WAIT_MS: i64 = 30 * 60 * 1000;

/// What to do with one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Put it in `group`, with what is happening.
    Put { node: Uuid, group: &'static str, why: Option<String>, step: String, attempts: Option<i64> },
    /// Move it with the runner menu's `verb`.
    Move { node: Uuid, verb: Verb },
    /// Hand it to the user, with why.
    HandOver { node: Uuid, why: String },
    /// Before handing it over, diagnose why it stalled: owe a diagnosis and
    /// start its run with `verb`, whose first step is the diagnosis session.
    Diagnose { node: Uuid, verb: Verb, stall: String },
    /// `problem` in tod stops it: it waits for another build. `found` is its
    /// diagnosis the first time, `None` when a new build was tried in vain.
    Hold { node: Uuid, problem: String, found: Option<String> },
    /// Try this waiting task on the running build.
    Try { node: Uuid },
    /// The task a new build was tried on got past `problem`.
    Solved { problem: String },
}

/// The same failure on several tasks is one problem: its signature, or the
/// task itself when the words say nothing.
fn problem_of(node: Uuid, stall: &str) -> String {
    let signature = tod_store::failure_signature::of_text(stall);
    if signature.is_empty() { node.to_string() } else { signature }
}

/// The waiting tasks to try on the running build: one for each problem not yet
/// seen on it and not being tried, the longest waiting that may still spend.
fn trials(held: &[Task], limits: &Limits) -> Vec<Decision> {
    let mut problems: std::collections::BTreeMap<String, Vec<&Task>> = Default::default();
    for task in held.iter().filter(|t| t.group == WAITING_FIX && !limits.declined.contains(&t.node_id)) {
        problems.entry(task.problem.clone().unwrap_or_else(|| task.node_id.to_string())).or_default().push(task);
    }
    problems
        .into_iter()
        .filter(|(problem, tasks)| {
            tasks.iter().all(|t| t.seen_build != limits.build)
                && !held.iter().any(|t| t.trial_at.is_some() && t.problem.as_ref() == Some(problem))
        })
        .filter_map(|(_, tasks)| {
            tasks.into_iter().filter(|t| !limits.over.contains_key(&t.node_id)).min_by_key(|t| (t.entered_at, t.node_id))
        })
        .map(|task| Decision::Try { node: task.node_id })
        .collect()
}

fn stall_words(stall: &Stall) -> String {
    match stall {
        Stall::Failed { error } => format!("Failed: {error}"),
        Stall::Stopped { reason } => format!("Stopped: {reason}"),
        Stall::NotStarted => "Not started".into(),
    }
}

/// What the task is doing, for Moving again.
fn moving_words(standing: &NodeStanding) -> String {
    match &standing.actor {
        NextActor::Working { .. } => "Working".into(),
        NextActor::Others { wait } => match &wait.detail {
            Some(detail) => format!("Waiting: {detail}"),
            None => "Waiting on someone else".into(),
        },
        NextActor::You { .. } => "Waiting on you".into(),
        NextActor::Done => "Done".into(),
    }
}

/// The verb that gets a stalled task moving, or why the user must.
fn verb_for(standing: &NodeStanding) -> Result<Verb, String> {
    match &standing.actor {
        NextActor::You { why: YouReason::NotStarted, .. } => Ok(Verb::Start),
        NextActor::You { why: YouReason::Stopped { reason }, .. } if crate::next_actor::is_budget_stop(reason) => {
            Err(format!("its spending budget is spent ({reason}); renewing it is yours"))
        }
        NextActor::You { why: YouReason::Stopped { .. } | YouReason::Failed { .. }, .. } => Ok(Verb::Resume),
        _ => Err("it is not stalled".into()),
    }
}

/// The pass's decisions, from the tasks it holds and every task's standing.
/// Pure, so the rules are tested without a store.
pub fn decide(held: &[Task], standings: &HashMap<Uuid, NodeStanding>, limits: &Limits) -> Vec<Decision> {
    let mut out = Vec::new();
    let held_by: HashMap<Uuid, &Task> = held.iter().map(|t| (t.node_id, t)).collect();
    // 1. New stalled tasks, in a stable order.
    let mut fresh: Vec<(&Uuid, Stall)> = standings
        .iter()
        .filter_map(|(id, s)| match Supervision::of(s) {
            Supervision::Stalled(stall) => Some((id, stall)),
            _ => None,
        })
        .filter(|(id, _)| held_by.get(id).is_none_or(|t| t.group == FINISHED))
        .filter(|(id, _)| !limits.running.contains(id))
        .filter(|(id, _)| limits.scope.as_ref().is_none_or(|scope| scope.contains(id)))
        .collect();
    fresh.sort_by_key(|(id, _)| **id);
    for (id, stall) in fresh {
        out.push(Decision::Put {
            node: *id,
            group: UP_NEXT,
            why: Some(stall_words(&stall)),
            step: "Stalled: up next".into(),
            attempts: Some(0),
        });
    }
    // 2. Follow what it holds.
    let mut up_next: Vec<&Task> = Vec::new();
    for task in held {
        if task.group == WAITING_FIX {
            if limits.declined.contains(&task.node_id) {
                out.push(Decision::HandOver {
                    node: task.node_id,
                    why: "The fix to tod it waited for was declined.".into(),
                });
            }
            continue;
        }
        if task.group == HANDED {
            // Its request is gone and it still stands: nobody has it, so try it again.
            if limits.withdrawn.contains(&task.node_id)
                && standings.get(&task.node_id).is_some_and(|s| matches!(Supervision::of(s), Supervision::Stalled(_)))
            {
                out.push(Decision::Put {
                    node: task.node_id,
                    group: UP_NEXT,
                    why: None,
                    step: "Its request was withdrawn: trying it again".into(),
                    attempts: Some(0),
                });
                continue;
            }
            // What it waited on the user for is over: follow it again.
            if let Some(standing) = standings.get(&task.node_id)
                && matches!(Supervision::of(standing), Supervision::Neither)
                && !matches!(standing.actor, NextActor::Done)
            {
                out.push(Decision::Put {
                    node: task.node_id,
                    group: MOVING,
                    why: None,
                    step: moving_words(standing),
                    attempts: Some(0),
                });
            }
            continue;
        }
        if matches!(task.group.as_str(), LEFT | FINISHED) {
            continue;
        }
        if let Some(spent) = limits.over.get(&task.node_id) {
            out.push(Decision::HandOver { node: task.node_id, why: spent.clone() });
            continue;
        }
        let Some(standing) = standings.get(&task.node_id) else {
            // No longer a lifecycle task (deleted, or Lifecycle turned off).
            out.push(Decision::Put {
                node: task.node_id,
                group: FINISHED,
                why: None,
                step: "No longer a task the Shepherd can move".into(),
                attempts: None,
            });
            continue;
        };
        let supervision = Supervision::of(standing);
        if limits.running.contains(&task.node_id) && matches!(supervision, Supervision::Stalled(_)) {
            if task.group != MOVING || task.step != RUNNING {
                out.push(Decision::Put {
                    node: task.node_id,
                    group: MOVING,
                    why: None,
                    step: RUNNING.into(),
                    attempts: None,
                });
            }
            continue;
        }
        if let (Some(since), Some(problem)) = (task.trial_at, &task.problem) {
            let moved_on = !task.phase.is_empty()
                && limits.phases.get(&task.node_id).is_some_and(|phase| *phase != task.phase);
            let worked = task.group == MOVING
                && matches!(standing.actor, NextActor::Working { .. })
                && limits.now - since > TRIAL_MS;
            if moved_on || worked || matches!(standing.actor, NextActor::Done) {
                out.push(Decision::Solved { problem: problem.clone() });
                continue;
            }
            if let Supervision::Stalled(stall) = &supervision
                && task.group == MOVING
                && problem_of(task.node_id, &stall_words(stall)) == *problem
            {
                out.push(Decision::Hold { node: task.node_id, problem: problem.clone(), found: None });
                continue;
            }
        }
        match (&standing.actor, &supervision) {
            (NextActor::Done, _) => out.push(Decision::Put {
                node: task.node_id,
                group: FINISHED,
                why: None,
                step: "Finished".into(),
                attempts: None,
            }),
            (_, Supervision::ForYou(_)) => out.push(Decision::Put {
                node: task.node_id,
                group: HANDED,
                why: None,
                step: "Waiting on you in Resolve blockers".into(),
                attempts: None,
            }),
            (_, Supervision::Stalled(stall)) if task.group == MOVING && task.attempts >= TRIES => {
                // Why it stands now, unless that only says a diagnosis ran: then
                // the reason kept when the diagnosis was asked for. An older kept
                // reason never hides a newer stop (a spent session limit once
                // reached the user as "Not started").
                let words = match stall_words(stall) {
                    now if !now.contains(crate::autopilot::DIAGNOSED) => now,
                    _ if !task.stall.is_empty() => task.stall.clone(),
                    _ if !task.why.is_empty() => task.why.clone(),
                    now => now,
                };
                let nothing = task.found == store::FOUND_NOTHING || task.diagnosis.as_deref() == Some(NO_CAUSE);
                let again = if nothing && task.diagnoses < DIAGNOSES { verb_for(standing).ok() } else { None };
                if let Some(verb) = again {
                    out.push(Decision::Diagnose { node: task.node_id, verb, stall: words });
                } else if let Some(found) = &task.diagnosis {
                    out.push(if task.found == store::FOUND_TOD {
                        Decision::Hold {
                            node: task.node_id,
                            problem: problem_of(task.node_id, &words),
                            found: Some(found.clone()),
                        }
                    } else {
                        Decision::HandOver { node: task.node_id, why: format!("{words}\n\nDiagnosis: {found}") }
                    });
                } else if task.diagnose {
                    if limits.now - task.updated_at > DIAGNOSIS_WAIT_MS {
                        out.push(Decision::HandOver {
                            node: task.node_id,
                            why: format!("{words}\n\nIts diagnosis did not finish."),
                        });
                    }
                } else {
                    match verb_for(standing) {
                        Ok(verb) => out.push(Decision::Diagnose { node: task.node_id, verb, stall: words }),
                        Err(_) => out.push(Decision::HandOver { node: task.node_id, why: words }),
                    }
                }
            }
            (_, Supervision::Stalled(stall)) if task.group == MOVING => out.push(Decision::Put {
                node: task.node_id,
                group: UP_NEXT,
                why: Some(stall_words(stall)),
                step: "Stalled again: up next".into(),
                attempts: None,
            }),
            (_, Supervision::Stalled(_)) => up_next.push(task),
            (_, Supervision::Neither) if task.group != MOVING || task.step != moving_words(standing) => {
                out.push(Decision::Put {
                    node: task.node_id,
                    group: MOVING,
                    why: None,
                    step: moving_words(standing),
                    attempts: None,
                })
            }
            _ => {}
        }
    }
    out.extend(trials(held, limits));
    // 3. Move up to SLOTS, the user's "next" first, then the longest waiting.
    up_next.sort_by_key(|t| (!t.first, t.entered_at));
    let busy = held.iter().filter(|t| t.group == store::SHEPHERDING).count();
    for task in up_next.into_iter().take(limits.slots.saturating_sub(busy)) {
        match verb_for(&standings[&task.node_id]) {
            Ok(verb) => out.push(Decision::Move { node: task.node_id, verb }),
            Err(why) => out.push(Decision::HandOver { node: task.node_id, why }),
        }
    }
    out
}

/// What one pass did, for the daemon's log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub moved: Vec<Uuid>,
    pub handed: Vec<Uuid>,
    pub failed: Vec<(Uuid, String)>,
}

fn put(ctx: &Ctx, node: Uuid, group: &str, why: Option<String>, step: String, attempts: Option<i64>, now: i64) -> Result<()> {
    ctx.fleet.interview(
        ACTOR,
        InterviewCommand::Shepherd(Op::Put { node, group: group.into(), why, step, attempts, at: now }),
    )?;
    Ok(())
}

/// Hand `node` to the user: one pending request, the Handed group.
fn hand_over(ctx: &Ctx, node: Uuid, why: &str, now: i64) -> Result<()> {
    let pending = ctx.fleet.read(|conn| {
        Ok(DecisionRepo::new(conn)
            .list_for_node(node)?
            .into_iter()
            .any(|d| d.status == DECISION_PENDING && d.protocol.as_deref() == Some(PROTOCOL)))
    })?;
    if !pending {
        ctx.fleet.interview(
            ACTOR,
            InterviewCommand::AskDecision {
                node_id: node,
                conversation_id: None,
                protocol: Some(PROTOCOL.into()),
                decision: NewDecision {
                    question: format!("tod could not get this task moving. {why}"),
                    options: vec![GIVE_BACK.into(), LEAVE_TO_ME.into()],
                    reason: REASON_BROKEN.into(),
                    ..Default::default()
                },
            },
        )?;
    }
    put(ctx, node, HANDED, None, format!("Handed to you: {why}"), None, now)
}

/// Keep `node` until another build of tod. The first time, its problem is
/// recorded as a lesson for whoever fixes tod; nobody is asked anything.
fn hold(ctx: &Ctx, node: Uuid, problem: &str, found: Option<&str>, build: &str, now: i64) -> Result<()> {
    let step = match found {
        Some(found) => {
            ctx.fleet.interview(
                ACTOR,
                InterviewCommand::Lessons(tod_store::lessons::Op::AddShepherdGap {
                    node,
                    text: found.replace(" (The cause is in the app, not the task.)", ""),
                    target: "tod".into(),
                    key: format!("{PROBLEM_KEY}{problem}:{now}"),
                }),
            )?;
            "Stopped by a problem in tod: waiting for a new build".to_string()
        }
        None => format!("Still stops it on tod {}: waiting for a new build", store::build_name(build)),
    };
    ctx.fleet.interview(
        ACTOR,
        InterviewCommand::Shepherd(Op::Hold { node, problem: problem.into(), build: build.into(), step, at: now }),
    )?;
    Ok(())
}

/// A task got past `problem` on this build: its lessons are applied, and the
/// tasks waiting for it go on.
fn solved(ctx: &Ctx, problem: &str, build: &str, now: i64) -> Result<()> {
    let ids: Vec<Uuid> = ctx.fleet.read(|conn| {
        Ok(fixes(conn)?.into_iter().filter(|fix| fix.problem == problem).flat_map(|fix| fix.open_lessons).collect())
    })?;
    if !ids.is_empty() {
        let applied_ref = format!("tod {}", store::build_name(build));
        ctx.fleet.interview(ACTOR, InterviewCommand::Lessons(tod_store::lessons::Op::Apply { ids, applied_ref }))?;
    }
    ctx.fleet.interview(
        ACTOR,
        InterviewCommand::Shepherd(Op::Solved { problem: problem.into(), build: build.into(), at: now }),
    )?;
    Ok(())
}

/// Tasks handed over when their diagnosis was lost are diagnosed once more by
/// tod itself, a few at a time: their request is withdrawn.
fn rediagnose_lost(ctx: &Ctx, held: &[Task], slots: i64, now: i64) -> Result<()> {
    let busy = held.iter().filter(|t| t.diagnose).count();
    let lost = held
        .iter()
        .filter(|t| t.group == HANDED && t.diagnoses == 0 && t.diagnosis.as_deref() == Some(NO_CAUSE))
        .take((slots.max(1) as usize).saturating_sub(busy));
    for task in lost {
        let pending = ctx.fleet.read(|conn| {
            Ok(DecisionRepo::new(conn)
                .list_for_node(task.node_id)?
                .into_iter()
                .find(|d| d.status == DECISION_PENDING && d.protocol.as_deref() == Some(PROTOCOL)))
        })?;
        let Some(request) = pending else { continue };
        ctx.fleet.interview(ACTOR, InterviewCommand::WithdrawDecision { decision_id: request.id })?;
        put(ctx, task.node_id, MOVING, None, "Its diagnosis was lost: diagnosing it again".into(), Some(TRIES), now)?;
    }
    Ok(())
}

/// Act on the answers to the requests it filed: give back, or leave to the user.
fn settle_answers(ctx: &Ctx, held: &[Task], now: i64) -> Result<()> {
    for task in held.iter().filter(|t| t.group == HANDED) {
        let answered = ctx.fleet.read(|conn| {
            let repo = DecisionRepo::new(conn);
            let latest = repo
                .list_for_node(task.node_id)?
                .into_iter()
                .filter(|d| d.protocol.as_deref() == Some(PROTOCOL) && d.created_at >= task.updated_at)
                .last();
            Ok(match latest {
                Some(d) if d.status != DECISION_PENDING => {
                    repo.get_with_answers(d.id)?
                        .and_then(|w| w.answers.last().and_then(|a| a.option))
                        .and_then(|n| d.options.get(usize::try_from(n).ok()?.checked_sub(1)?).cloned())
                }
                _ => None,
            })
        })?;
        let op = match answered.as_deref() {
            Some(GIVE_BACK) => Op::Put {
                node: task.node_id,
                group: UP_NEXT.into(),
                why: None,
                step: "You gave it back".into(),
                attempts: Some(0),
                at: now,
            },
            Some(WAIT_FOR_FIX) => Op::Put {
                node: task.node_id,
                group: WAITING_FIX.into(),
                why: None,
                step: "Waiting for a fix to tod".into(),
                attempts: None,
                at: now,
            },
            Some(LEAVE_TO_ME) => Op::Leave { node: task.node_id, at: now },
            _ => continue,
        };
        ctx.fleet.interview(ACTOR, InterviewCommand::Shepherd(op))?;
    }
    Ok(())
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What the pass needs to know beyond the standings: the limits, who spent
/// too much in the last day, and which fixes were declined.
fn limits(conn: &rusqlite::Connection, state: &store::State, held: &[Task], now: i64) -> Result<Limits> {
    let mut out = Limits { slots: state.slots.max(1) as usize, now, build: build(), ..Default::default() };
    let problems = fixes(conn)?;
    let limit_micros = state.day_limit_usd.max(0) as u64 * 1_000_000;
    for task in held {
        if task.group == HANDED {
            // Newest first.
            let asked = DecisionRepo::new(conn).list_for_node(task.node_id)?;
            if asked
                .iter()
                .find(|d| d.protocol.as_deref() == Some(PROTOCOL))
                .is_some_and(|d| d.status == DECISION_WITHDRAWN)
            {
                out.withdrawn.insert(task.node_id);
            }
        }
        if matches!(task.group.as_str(), LEFT | FINISHED | HANDED) {
            continue;
        }
        if task.group == WAITING_FIX {
            let declined = problems.iter().any(|fix| {
                Some(&fix.problem) == task.problem.as_ref() && fix.status == tod_store::lessons::STATUS_DECLINED
            });
            if declined {
                out.declined.insert(task.node_id);
            }
        }
        if task.trial_at.is_some()
            && let Some(phase) = tod_store::phase::PhaseRepo::new(conn).current_state(task.node_id)?
        {
            out.phases.insert(task.node_id, phase);
        }
        let spent = tod_store::conversation_usage::node_cost_since(conn, task.node_id, now - DAY_MS)?;
        if spent.micros > limit_micros {
            out.over.insert(
                task.node_id,
                format!(
                    "It spent ${:.2} in the last day, over the ${} limit.",
                    spent.micros as f64 / 1e6,
                    state.day_limit_usd
                ),
            );
        }
    }
    Ok(out)
}

/// The run so far, for the panel and `tod-cli shepherd status`.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Totals {
    /// When it was turned on (ms).
    pub run_since: Option<i64>,
    /// Tasks it got moving.
    pub moved: i64,
    /// What the tasks it holds spent since then, in millionths of a dollar.
    pub micros: u64,
}

pub fn totals(conn: &rusqlite::Connection) -> Result<Totals> {
    let state = store::state(conn)?;
    let Some(since) = state.run_since else {
        return Ok(Totals { moved: state.moved, ..Default::default() });
    };
    let mut micros = 0;
    for task in store::tasks(conn)? {
        micros += tod_store::conversation_usage::node_cost_since(conn, task.node_id, since)?.micros;
    }
    Ok(Totals { run_since: Some(since), moved: state.moved, micros })
}

/// What the event key of a problem's lesson starts with, after its task: then
/// the problem and when it was recorded. Other shepherd lessons (notes the
/// shepherd agents make about their own instructions) are not problems in tod.
const PROBLEM_KEY: &str = "tod:";

/// A problem in tod the Shepherd found, and the tasks it stopped.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Fix {
    /// What tells it from others ([`Task::problem`]).
    pub problem: String,
    pub summary: String,
    /// `new` (recorded), `grouped` (a process review has it), `applied`
    /// (fixed: `applied_ref` says where), `declined`.
    pub status: String,
    pub applied_ref: String,
    /// Every task it stopped, and those of them it still holds.
    pub nodes: Vec<Uuid>,
    pub held: Vec<Uuid>,
    /// The task the running build is being tried on.
    pub trying: Option<Uuid>,
    /// The lessons behind it, newest first, and those not settled.
    pub lessons: Vec<Uuid>,
    #[serde(skip)]
    pub open_lessons: Vec<Uuid>,
}

impl Fix {
    /// Where it stands, in words.
    pub fn stage(&self) -> String {
        match self.status.as_str() {
            _ if self.trying.is_some() => "Trying the fix on 1 task".into(),
            tod_store::lessons::STATUS_DECLINED => "Dismissed".into(),
            _ if !self.held.is_empty() => "Waiting for a new build".into(),
            tod_store::lessons::STATUS_APPLIED if self.applied_ref.is_empty() => "Fixed".into(),
            tod_store::lessons::STATUS_APPLIED => format!("Fixed in {}", self.applied_ref),
            _ => "Holds nothing up".into(),
        }
    }
}

/// The problems in tod, newest first, one on several tasks as one.
pub fn fixes(conn: &rusqlite::Connection) -> Result<Vec<Fix>> {
    let mut lessons = tod_store::lessons::list(conn, None, Some(tod_store::lessons::SOURCE_SHEPHERD))?;
    lessons.sort_by_key(|l| std::cmp::Reverse(l.created_at));
    let tasks = store::tasks(conn)?;
    let mut out: Vec<Fix> = Vec::new();
    for lesson in lessons {
        let prefix = format!("shepherd-gap:{}:{PROBLEM_KEY}", lesson.node_id);
        let Some(problem) = lesson.event_key.strip_prefix(&prefix).and_then(|rest| rest.split(':').next()) else {
            continue;
        };
        let at = out.iter().position(|fix| fix.problem == problem).unwrap_or_else(|| {
            let mine = || tasks.iter().filter(|t| t.problem.as_deref() == Some(problem));
            out.push(Fix {
                problem: problem.to_string(),
                summary: lesson.summary.clone(),
                status: lesson.status.clone(),
                applied_ref: lesson.applied_ref.clone(),
                nodes: Vec::new(),
                held: mine().map(|t| t.node_id).collect(),
                trying: mine().find(|t| t.trial_at.is_some()).map(|t| t.node_id),
                lessons: Vec::new(),
                open_lessons: Vec::new(),
            });
            out.len() - 1
        });
        let fix = &mut out[at];
        fix.lessons.push(lesson.id);
        if matches!(lesson.status.as_str(), tod_store::lessons::STATUS_NEW | tod_store::lessons::STATUS_GROUPED) {
            fix.open_lessons.push(lesson.id);
        }
        if !fix.nodes.contains(&lesson.node_id) {
            fix.nodes.push(lesson.node_id);
        }
    }
    Ok(out)
}

/// The tasks the Shepherd's source collection selects, or `None` when it has
/// none (every stalled task). A source that no longer exists is an error: the
/// Shepherd takes nothing rather than more than the user chose.
fn scope(
    conn: &rusqlite::Connection,
    standings: &HashMap<Uuid, NodeStanding>,
) -> Result<Option<std::collections::HashSet<Uuid>>> {
    let Some(id) = store::source(conn)? else { return Ok(None) };
    let Some(saved) = tod_store::saved_views::collection(conn, &id)? else {
        anyhow::bail!("the Shepherd's source collection {id} no longer exists: choose another in its title bar");
    };
    let chips = crate::collection::model::chips_from_value(saved.chips)
        .map_err(|error| anyhow::anyhow!("the Shepherd's source collection {id} cannot be read: {error}"))?;
    let config = crate::collection::Config { id: saved.id, name: saved.name, chips };
    let items = crate::collection::items_of(conn, standings)?;
    let links = crate::collection::links::Links::load(conn)?;
    Ok(Some(
        crate::collection::selected_in(&items, &links, &config)
            .into_iter()
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect(),
    ))
}

/// Whether `node` still stands stalled, read again now: no run of it is in
/// progress and it waits on nothing else.
fn still_stalled(ctx: &Ctx, node: Uuid) -> Result<bool> {
    if let Some(daemon) = ctx.daemon
        && daemon.snapshot()?.iter().any(|run| run.node == node && run.running)
    {
        return Ok(false);
    }
    let standings = crate::next_actor::compute(ctx.fleet, ctx.root)?;
    Ok(standings.get(&node).is_some_and(|s| matches!(Supervision::of(s), Supervision::Stalled(_))))
}

/// A task that got going by itself: followed afresh, owing no diagnosis.
fn came_back(ctx: &Ctx, node: Uuid, now: i64) -> Result<()> {
    put(ctx, node, MOVING, None, "It got going by itself".into(), Some(0), now)
}

/// One pass, when the Shepherd is on and not paused.
pub fn pass(ctx: &Ctx, now: i64) -> Result<Report> {
    let mut report = Report::default();
    let state = ctx.fleet.read(|conn| store::state(conn))?;
    if !state.running() {
        return Ok(report);
    }
    let held = ctx.fleet.read(|conn| store::tasks(conn))?;
    settle_answers(ctx, &held, now)?;
    let held = ctx.fleet.read(|conn| store::tasks(conn))?;
    rediagnose_lost(ctx, &held, state.slots, now)?;
    let held = ctx.fleet.read(|conn| store::tasks(conn))?;
    let mut limits = ctx.fleet.read(|conn| limits(conn, &state, &held, now))?;
    let standings = crate::next_actor::compute(ctx.fleet, ctx.root)?;
    if let Some(daemon) = ctx.daemon {
        limits.running = daemon.snapshot()?.into_iter().filter(|run| run.running).map(|run| run.node).collect();
    }
    limits.scope = ctx.fleet.read(|conn| scope(conn, &standings))?;
    for decision in decide(&held, &standings, &limits) {
        // A run may have come back, or gone on to a wait, since the standings
        // were read (the daemon resumes its runs as it starts): then nothing is
        // stalled. The same is asked again when the runner refuses.
        if let Decision::Diagnose { node, .. } | Decision::Move { node, .. } = &decision
            && !still_stalled(ctx, *node)?
        {
            came_back(ctx, *node, now)?;
            continue;
        }
        match decision {
            Decision::Put { node, group, why, step, attempts } => put(ctx, node, group, why, step, attempts, now)?,
            Decision::HandOver { node, why } => {
                hand_over(ctx, node, &why, now)?;
                report.handed.push(node);
            }
            Decision::Hold { node, problem, found } => hold(ctx, node, &problem, found.as_deref(), &limits.build, now)?,
            Decision::Try { node } => {
                let op = Op::Try { node, build: limits.build.clone(), at: now };
                ctx.fleet.interview(ACTOR, InterviewCommand::Shepherd(op))?;
            }
            Decision::Solved { problem } => solved(ctx, &problem, &limits.build, now)?,
            Decision::Diagnose { node, verb, stall } => {
                let phase = ctx
                    .fleet
                    .read(|conn| tod_store::phase::PhaseRepo::new(conn).current_state(node))?
                    .unwrap_or_default();
                ctx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Diagnose { node, stall: stall.clone(), phase, at: now }))?;
                let who = Who::Shepherd("daemon".into());
                let started = crate::runner_operator::perform(ctx, node, verb, &Options::default(), &who, &mut |_| {});
                let failed = match started {
                    Ok(done) if !done.failed => None,
                    Ok(done) => Some(done.message),
                    Err(error) => Some(format!("{error:#}")),
                };
                if let Some(error) = failed {
                    if !still_stalled(ctx, node)? {
                        came_back(ctx, node, now)?;
                        continue;
                    }
                    let why = format!("{stall}\n\nIts diagnosis could not start: {error}");
                    hand_over(ctx, node, &why, now)?;
                    report.failed.push((node, why));
                }
            }
            Decision::Move { node, verb } => {
                let attempts = held.iter().find(|t| t.node_id == node).map_or(0, |t| t.attempts);
                put(ctx, node, store::SHEPHERDING, None, format!("Running \"{}\"", verb.action().label()), None, now)?;
                let who = Who::Shepherd("daemon".into());
                match crate::runner_operator::perform(ctx, node, verb, &Options::default(), &who, &mut |_| {}) {
                    Ok(done) if !done.failed => {
                        put(ctx, node, MOVING, None, done.message, Some(attempts + 1), now)?;
                        report.moved.push(node);
                    }
                    Ok(done) => {
                        hand_over(ctx, node, &done.message, now)?;
                        report.handed.push(node);
                    }
                    Err(_) if !still_stalled(ctx, node)? => came_back(ctx, node, now)?,
                    Err(error) => {
                        let why = format!("\"{}\" failed: {error:#}", verb.action().label());
                        hand_over(ctx, node, &why, now)?;
                        report.failed.push((node, why));
                    }
                }
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::next_actor::{ExternalWait, WaitKind};

    fn three() -> Limits {
        Limits { slots: 3, ..Default::default() }
    }

    fn standing(actor: NextActor) -> NodeStanding {
        NodeStanding { node_id: Uuid::nil(), actor, deferred: None, dependency_detail: None }
    }
    fn you(why: YouReason) -> NodeStanding {
        standing(NextActor::You { why, since: 0 })
    }
    fn others() -> NodeStanding {
        standing(NextActor::Others {
            wait: ExternalWait {
                kind: WaitKind::Checks,
                who: None,
                detail: Some("checks".into()),
                since: 0,
                next_check_ms: None,
                overdue: false,
                retry: None,
            },
        })
    }
    pub(super) fn held(node: Uuid, group: &str, attempts: i64, entered_at: i64) -> Task {
        Task {
            node_id: node,
            group: group.into(),
            why: String::new(),
            step: String::new(),
            attempts,
            first: false,
            entered_at,
            updated_at: entered_at,
            diagnose: false,
            diagnosis: None,
            stall: String::new(),
            diagnoses: 0,
            found: String::new(),
            problem: None,
            seen_build: String::new(),
            trial_at: None,
            phase: String::new(),
        }
    }

    /// Seen live: a run held up for an hour flipped between "Stalled" and
    /// "Working" at every pass.
    #[test]
    fn a_task_whose_run_is_in_progress_stays_put_whatever_its_standing_says() {
        let a = Uuid::new_v4();
        let standings = HashMap::from([(a, you(YouReason::NotStarted))]);
        let limits = Limits { running: [a].into_iter().collect(), ..three() };
        assert_eq!(decide(&[], &standings, &limits), vec![], "not taken");
        let up = held(a, UP_NEXT, 0, 0);
        assert!(matches!(&decide(&[up], &standings, &limits)[..], [Decision::Put { group: MOVING, .. }]));
        let moving = Task { step: RUNNING.into(), ..held(a, MOVING, 1, 0) };
        assert_eq!(decide(&[moving], &standings, &limits), vec![], "and nothing is written again");
    }

    /// Seen live: 160 sessions spent reached the user as "Not started", the
    /// reason kept from an earlier stall.
    #[test]
    fn a_kept_reason_never_hides_why_the_task_stands_now() {
        let a = Uuid::new_v4();
        let stopped = |reason: &str| HashMap::from([(a, you(YouReason::Stopped { reason: reason.into() }))]);
        let task = Task { stall: "Not started".into(), ..held(a, MOVING, 1, 0) };
        let spent = decide(std::slice::from_ref(&task), &stopped("budget spent: 160 sessions over the run"), &three());
        assert_eq!(
            spent,
            vec![Decision::HandOver { node: a, why: "Stopped: budget spent: 160 sessions over the run".into() }]
        );
        let diagnosed = Task { diagnosis: Some("X".into()), found: store::FOUND_TASK.into(), ..task };
        let after = decide(&[diagnosed], &stopped(crate::autopilot::DIAGNOSED), &three());
        assert_eq!(after, vec![Decision::HandOver { node: a, why: "Not started\n\nDiagnosis: X".into() }]);
    }

    #[test]
    fn stalled_tasks_go_up_next_and_others_are_not_taken() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let standings = HashMap::from([
            (a, you(YouReason::NotStarted)),
            (b, you(YouReason::Request { count: 1, ended: None })),
            (c, you(YouReason::DraftReady { detail: None })),
        ]);
        let out = decide(&[], &standings, &three());
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(matches!(&out[0], Decision::Put { node, group: UP_NEXT, .. } if *node == a));
    }

    #[test]
    fn a_source_collection_limits_which_stalled_tasks_it_takes() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let standings = HashMap::from([(a, you(YouReason::NotStarted)), (b, you(YouReason::NotStarted))]);
        let limits = Limits { scope: Some([b].into_iter().collect()), ..three() };
        let out = decide(&[], &standings, &limits);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(matches!(&out[0], Decision::Put { node, group: UP_NEXT, .. } if *node == b));
    }

    #[test]
    fn up_next_is_moved_by_the_menus_action_and_a_budget_stop_is_the_users() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let standings = HashMap::from([
            (a, you(YouReason::NotStarted)),
            (b, you(YouReason::Failed { error: "x".into() })),
            (c, you(YouReason::Stopped { reason: "budget spent: 8 sessions".into() })),
        ]);
        let tasks = [held(a, UP_NEXT, 0, 1), held(b, UP_NEXT, 0, 2), held(c, UP_NEXT, 0, 3)];
        let out = decide(&tasks, &standings, &three());
        assert!(out.contains(&Decision::Move { node: a, verb: Verb::Start }), "{out:?}");
        assert!(out.contains(&Decision::Move { node: b, verb: Verb::Resume }), "{out:?}");
        assert!(out.iter().any(|d| matches!(d, Decision::HandOver { node, .. } if *node == c)), "{out:?}");
    }

    #[test]
    fn a_task_that_stalls_again_is_handed_over_and_a_moving_one_is_followed() {
        let (a, b, d) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let standings = HashMap::from([
            (a, you(YouReason::Failed { error: "again".into() })),
            (b, others()),
            (d, standing(NextActor::Done)),
        ]);
        let tasks = [held(a, MOVING, 1, 1), held(b, UP_NEXT, 0, 2), held(d, MOVING, 1, 3)];
        let out = decide(&tasks, &standings, &three());
        // First it is diagnosed: its run starts with the diagnosis session.
        assert!(out.iter().any(|x| matches!(x, Decision::Diagnose { node, verb: Verb::Resume, stall } if stall == "Failed: again" && *node == a)), "{out:?}");
        // While the diagnosis runs, nothing is decided for it.
        let mut owed = tasks.clone();
        owed[0].diagnose = true;
        assert!(!decide(&owed, &standings, &three()).iter().any(|x| matches!(x, Decision::HandOver { node, .. } | Decision::Diagnose { node, .. } if *node == a)));
        // A diagnosis that takes too long is given up.
        let late = Limits { now: DIAGNOSIS_WAIT_MS + 10, ..three() };
        assert!(decide(&owed, &standings, &late).iter().any(|x| matches!(x, Decision::HandOver { node, why } if *node == a && why.contains("did not finish"))));
        // Once diagnosed, it is handed over with what was found.
        owed[0].diagnose = false;
        owed[0].diagnosis = Some("The branch is checked out elsewhere.".into());
        let out = decide(&owed, &standings, &three());
        assert!(out.iter().any(|x| matches!(x, Decision::HandOver { node, why } if *node == a && why.contains("checked out elsewhere"))), "{out:?}");
        assert!(out.iter().any(|x| matches!(x, Decision::Put { node, group: MOVING, .. } if *node == b)), "{out:?}");
        assert!(out.iter().any(|x| matches!(x, Decision::Put { node, group: FINISHED, .. } if *node == d)), "{out:?}");
    }

    #[test]
    fn the_users_next_goes_first_and_left_tasks_are_never_touched() {
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let standings: HashMap<_, _> = ids.iter().map(|id| (*id, you(YouReason::NotStarted))).collect();
        let mut tasks: Vec<Task> = ids.iter().enumerate().map(|(i, id)| held(*id, UP_NEXT, 0, i as i64)).collect();
        tasks[4].first = true;
        tasks[0].group = LEFT.into();
        let moved: Vec<Uuid> = decide(&tasks, &standings, &three())
            .into_iter()
            .filter_map(|d| match d {
                Decision::Move { node, .. } => Some(node),
                _ => None,
            })
            .collect();
        assert_eq!(moved, vec![ids[4], ids[1], ids[2]]);
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use crate::next_actor::YouReason;

    fn task(node: Uuid, group: &str) -> Task {
        super::tests::held(node, group, 0, 0)
    }

    #[test]
    fn over_the_days_limit_is_handed_over_and_slots_count_what_is_being_shepherded() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let stalled = |id| (id, NodeStanding { node_id: id, actor: NextActor::You { why: YouReason::NotStarted, since: 0 }, deferred: None, dependency_detail: None });
        let standings = HashMap::from([stalled(a), stalled(b), stalled(c)]);
        let limits = Limits {
            slots: 2,
            over: HashMap::from([(a, "it spent $50.00".to_string())]),
            ..Default::default()
        };
        let out = decide(&[task(a, UP_NEXT), task(b, UP_NEXT), task(c, store::SHEPHERDING)], &standings, &limits);
        assert!(out.iter().any(|d| matches!(d, Decision::HandOver { node, .. } if *node == a)), "{out:?}");
        let moved: Vec<_> = out.iter().filter(|d| matches!(d, Decision::Move { .. })).collect();
        assert_eq!(moved.len(), 1, "one slot is taken: {out:?}");
    }

    fn failed(id: Uuid, error: &str) -> (Uuid, NodeStanding) {
        let actor = NextActor::You { why: YouReason::Failed { error: error.into() }, since: 0 };
        (id, NodeStanding { node_id: id, actor, deferred: None, dependency_detail: None })
    }

    fn waiting(node: Uuid, seen: &str, entered_at: i64) -> Task {
        Task { problem: Some("p".into()), seen_build: seen.into(), entered_at, ..task(node, WAITING_FIX) }
    }

    fn on(build: &str) -> Limits {
        Limits { slots: 3, build: build.into(), ..Default::default() }
    }

    #[test]
    fn a_new_build_is_tried_on_one_waiting_task_that_may_still_spend() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let tasks = [waiting(a, "one", 1), waiting(b, "one", 2), waiting(c, "one", 3)];
        assert!(decide(&tasks, &HashMap::new(), &on("one")).is_empty(), "the same build is not tried");
        assert_eq!(decide(&tasks, &HashMap::new(), &on("two")), [Decision::Try { node: a }]);
        let over = Limits { over: HashMap::from([(a, "spent".to_string())]), ..on("two") };
        assert_eq!(decide(&tasks, &HashMap::new(), &over), [Decision::Try { node: b }]);
        // While one is tried, or once one failed on this build, the rest wait.
        let trying = Task { trial_at: Some(1), ..waiting(a, "two", 1) };
        let trying = Task { group: LEFT.into(), ..trying };
        assert!(decide(&[trying, tasks[1].clone()], &HashMap::new(), &on("two")).is_empty());
        assert!(decide(&[waiting(a, "two", 1), tasks[1].clone()], &HashMap::new(), &on("two")).is_empty());
    }

    #[test]
    fn a_declined_fix_hands_its_tasks_over() {
        let a = Uuid::new_v4();
        let limits = Limits { declined: [a].into_iter().collect(), ..on("two") };
        let out = decide(&[waiting(a, "one", 1)], &HashMap::new(), &limits);
        assert!(matches!(&out[..], [Decision::HandOver { node, .. }] if *node == a), "{out:?}");
    }

    #[test]
    fn a_tried_task_proves_the_fix_only_by_getting_past_where_it_stalled() {
        let a = Uuid::new_v4();
        let problem = problem_of(a, "Failed: boom");
        let tried = Task {
            problem: Some(problem.clone()),
            trial_at: Some(0),
            phase: "active".into(),
            attempts: 1,
            ..task(a, MOVING)
        };
        let run = |standing: (Uuid, NodeStanding), now: i64, phase: &str| {
            let limits = Limits { now, phases: HashMap::from([(a, phase.to_string())]), ..on("two") };
            decide(std::slice::from_ref(&tried), &HashMap::from([standing]), &limits)
        };
        let solved = [Decision::Solved { problem: problem.clone() }];
        let hold = [Decision::Hold { node: a, problem, found: None }];
        assert_eq!(run(failed(a, "boom"), 1, "active"), hold, "the same failure: not fixed");
        assert!(matches!(&run(failed(a, "other"), 1, "active")[..], [Decision::Diagnose { .. }]), "another failure proves nothing");
        assert_eq!(run(failed(a, "boom"), 1, "verifying"), solved, "it reached another state");
        let working = || {
            let actor = NextActor::Working { what: crate::next_actor::Work::GateCheck, since: 0 };
            (a, NodeStanding { node_id: a, actor, deferred: None, dependency_detail: None })
        };
        assert!(!run(working(), 1, "active").iter().any(|d| matches!(d, Decision::Solved { .. })), "starting is no proof");
        assert_eq!(run(working(), TRIAL_MS + 1, "active"), solved);
    }

    #[test]
    fn a_diagnosis_decides_who_waits_and_an_empty_one_is_tried_once_more() {
        let a = Uuid::new_v4();
        let diagnosed = |found: &str, diagnoses: i64| Task {
            attempts: 1,
            stall: "Failed: boom".into(),
            diagnosis: Some("Because.".into()),
            found: found.into(),
            diagnoses,
            ..task(a, MOVING)
        };
        let run = |task: Task| decide(&[task], &HashMap::from([failed(a, "boom")]), &on("one")).remove(0);
        assert!(matches!(run(diagnosed(store::FOUND_TOD, 1)), Decision::Hold { found: Some(_), .. }));
        assert!(matches!(run(diagnosed(store::FOUND_TASK, 1)), Decision::HandOver { why, .. } if why.contains("boom") && why.contains("Because.")));
        assert!(matches!(run(diagnosed(store::FOUND_NOTHING, 1)), Decision::Diagnose { .. }));
        assert!(matches!(run(diagnosed(store::FOUND_NOTHING, 2)), Decision::HandOver { .. }));
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;
    use crate::autopilot::local::RunnerState;
    use crate::interview::test_support::fixture;
    use crate::runner_operator::Daemon;
    use std::cell::RefCell;

    #[derive(Default)]
    struct FakeDaemon {
        calls: RefCell<Vec<String>>,
        running: std::cell::Cell<Option<Uuid>>,
        /// A start is refused because the run came back a moment before.
        refuses: bool,
    }

    impl Daemon for FakeDaemon {
        fn snapshot(&self) -> Result<Vec<RunnerState>> {
            Ok(self
                .running
                .get()
                .map(|node| RunnerState { node, running: true, pausing: false, since: 0, live: Default::default(), outcome: None })
                .into_iter()
                .collect())
        }
        fn start(&self, node: Uuid, renew_budget: bool) -> Result<()> {
            self.calls.borrow_mut().push(format!("start {node} renew={renew_budget}"));
            if self.refuses {
                self.running.set(Some(node));
                anyhow::bail!("it is running");
            }
            Ok(())
        }
        fn pause(&self, _: Uuid) -> Result<()> {
            Ok(())
        }
        fn stop(&self, _: Uuid) -> Result<()> {
            Ok(())
        }
    }

    fn held(fx: &crate::interview::test_support::Fixture) -> Option<Task> {
        fx.fleet.writer().flush().unwrap();
        fx.fleet.reload_if_stale().ok();
        fx.fleet.read(|conn| store::task(conn, fx.node)).unwrap()
    }

    #[test]
    fn off_it_does_nothing_and_on_it_starts_a_task_never_started() {
        let fx = fixture();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
        let daemon = FakeDaemon::default();
        let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: Some(&daemon) };
        pass(&ctx, 1).unwrap();
        assert!(held(&fx).is_none(), "off by default");
        fx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Enable { on: true, at: 2 })).unwrap();
        pass(&ctx, 3).unwrap();
        assert_eq!(held(&fx).unwrap().group, UP_NEXT);
        let report = pass(&ctx, 4).unwrap();
        assert_eq!(report.moved, vec![fx.node], "{report:?}");
        assert_eq!(daemon.calls.borrow().as_slice(), [format!("start {} renew=false", fx.node)]);
        let task = held(&fx).unwrap();
        assert_eq!((task.group.as_str(), task.attempts), (MOVING, 1));
    }

    /// Seen live: as the daemon restarted, a task read "Not started" just before
    /// its run was resumed, and the refused start became a request.
    #[test]
    fn a_run_that_came_back_since_the_standings_were_read_is_left_alone() {
        let fx = fixture();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
        let daemon = FakeDaemon { running: std::cell::Cell::new(Some(fx.node)), ..Default::default() };
        let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: Some(&daemon) };
        fx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Enable { on: true, at: 1 })).unwrap();
        for (group, attempts) in [(MOVING, 1), (UP_NEXT, 0)] {
            put(&ctx, fx.node, group, None, "up".into(), Some(attempts), 2).unwrap();
            let report = pass(&ctx, 3).unwrap();
            assert!(report.failed.is_empty() && report.handed.is_empty() && report.moved.is_empty(), "{report:?}");
            let task = held(&fx).unwrap();
            assert_eq!((task.group.as_str(), task.attempts, task.diagnose), (MOVING, attempts, false));
            // The next pass finds nothing to change.
            let steps = task.step.clone();
            pass(&ctx, 4).unwrap();
            assert_eq!((held(&fx).unwrap().step, held(&fx).unwrap().updated_at), (steps, task.updated_at));
        }
        assert!(daemon.calls.borrow().is_empty());
        assert!(fx.fleet.read(|conn| DecisionRepo::new(conn).list_for_node(fx.node)).unwrap().is_empty());
    }

    /// Seen live: the diagnosis was refused ("it is waiting on something else")
    /// because the task had gone on by itself, and that became a request.
    #[test]
    fn a_refusal_because_the_task_got_going_is_no_request() {
        for (group, attempts) in [(MOVING, 1), (UP_NEXT, 0)] {
            let fx = fixture();
            crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
            let daemon = FakeDaemon { refuses: true, ..Default::default() };
            let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: Some(&daemon) };
            fx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Enable { on: true, at: 1 })).unwrap();
            put(&ctx, fx.node, group, None, "up".into(), Some(attempts), 2).unwrap();
            let report = pass(&ctx, 3).unwrap();
            assert_eq!(daemon.calls.borrow().len(), 1);
            assert!(report.failed.is_empty() && report.handed.is_empty() && report.moved.is_empty(), "{report:?}");
            let task = held(&fx).unwrap();
            assert_eq!((task.group.as_str(), task.attempts, task.diagnose), (MOVING, 0, false));
            assert!(fx.fleet.read(|conn| DecisionRepo::new(conn).list_for_node(fx.node)).unwrap().is_empty());
        }
    }

    /// A new build withdraws the request; the task was then marked as the
    /// user's with nothing for them to answer.
    #[test]
    fn a_handed_task_whose_request_was_withdrawn_is_tried_again() {
        let fx = fixture();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
        let daemon = FakeDaemon::default();
        let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: Some(&daemon) };
        fx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Enable { on: true, at: 1 })).unwrap();
        put(&ctx, fx.node, UP_NEXT, Some("Failed: x".into()), "up".into(), Some(1), 2).unwrap();
        hand_over(&ctx, fx.node, "it failed twice", 3).unwrap();
        pass(&ctx, 4).unwrap();
        assert_eq!(held(&fx).unwrap().group, HANDED, "still the user's while the request is open");
        let request = fx.fleet.read(|conn| DecisionRepo::new(conn).list_for_node(fx.node)).unwrap().remove(0);
        fx.fleet.interview(ACTOR, InterviewCommand::WithdrawDecision { decision_id: request.id }).unwrap();
        pass(&ctx, 5).unwrap();
        let task = held(&fx).unwrap();
        assert_eq!((task.group.as_str(), task.attempts), (UP_NEXT, 0));
        assert_eq!(pass(&ctx, 6).unwrap().moved, vec![fx.node]);
    }

    #[test]
    fn handing_over_files_one_request_and_no_lesson_and_an_answer_gives_it_back() {
        let fx = fixture();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
        let daemon = FakeDaemon::default();
        let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: Some(&daemon) };
        fx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Enable { on: true, at: 1 })).unwrap();
        put(&ctx, fx.node, UP_NEXT, Some("Failed: x".into()), "up".into(), Some(1), 2).unwrap();
        hand_over(&ctx, fx.node, "it failed twice", 3).unwrap();
        hand_over(&ctx, fx.node, "it failed twice", 4).unwrap();
        let (requests, lessons) = fx
            .fleet
            .read(|conn| {
                let requests: Vec<_> = DecisionRepo::new(conn)
                    .list_for_node(fx.node)?
                    .into_iter()
                    .filter(|d| d.protocol.as_deref() == Some(PROTOCOL))
                    .collect();
                let lessons = tod_store::lessons::list(conn, None, Some(tod_store::lessons::SOURCE_SHEPHERD))?.len();
                Ok((requests, lessons))
            })
            .unwrap();
        assert_eq!(requests.len(), 1, "one request, however often");
        assert_eq!(lessons, 0, "what only the user can settle is no problem in tod");
        assert_eq!(held(&fx).unwrap().group, HANDED);
        fx.fleet
            .interview(
                tod_store::interview::ACTOR_USER,
                InterviewCommand::AnswerDecision { decision_id: requests[0].id, option: Some(1), text: None },
            )
            .unwrap();
        let task = held(&fx).unwrap();
        settle_answers(&ctx, &[task], 5).unwrap();
        assert_eq!(held(&fx).unwrap().group, UP_NEXT, "given back");
    }

    fn on(fx: &crate::interview::test_support::Fixture) {
        fx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Enable { on: true, at: 1 })).unwrap();
    }

    #[test]
    fn a_problem_in_tod_asks_nobody_and_closes_itself_once_a_build_gets_past_it() {
        let fx = fixture();
        let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: None };
        on(&fx);
        put(&ctx, fx.node, MOVING, None, "up".into(), Some(1), 2).unwrap();
        hold(&ctx, fx.node, "p", Some("It crashes. (The cause is in the app, not the task.)"), "one s1", 3).unwrap();
        let problems = || fx.fleet.read(|conn| fixes(conn)).unwrap();
        let found = problems();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].summary.as_str(), found[0].stage().as_str()), ("It crashes.", "Waiting for a new build"));
        assert_eq!(held(&fx).unwrap().group, WAITING_FIX);
        let asked = fx.fleet.read(|conn| Ok(DecisionRepo::new(conn).list_for_node(fx.node)?.len())).unwrap();
        assert_eq!(asked, 0, "the user is asked nothing");
        fx.fleet
            .interview(ACTOR, InterviewCommand::Shepherd(Op::Try { node: fx.node, build: "two s2".into(), at: 4 }))
            .unwrap();
        assert_eq!(problems()[0].stage(), "Trying the fix on 1 task");
        solved(&ctx, "p", "two s2", 5).unwrap();
        let found = problems();
        assert_eq!((found[0].stage().as_str(), found[0].held.len()), ("Fixed in tod two", 0));
        assert_eq!(held(&fx).unwrap().problem, None);
    }

    #[test]
    fn a_lost_diagnosis_is_run_again_without_the_user() {
        let fx = fixture();
        let ctx = Ctx { fleet: &fx.fleet, root: &fx.root, daemon: None };
        on(&fx);
        put(&ctx, fx.node, MOVING, None, "up".into(), Some(1), 2).unwrap();
        let shepherd = |actor: &str, op: Op| fx.fleet.interview(actor, InterviewCommand::Shepherd(op)).unwrap();
        shepherd(ACTOR, Op::Diagnose { node: fx.node, stall: "Failed: x".into(), phase: "active".into(), at: 3 });
        let lost = Op::Diagnosed { node: fx.node, cause: NO_CAUSE.into(), suggest: String::new(), tod: false, unknown: true, at: 4 };
        shepherd("autopilot", lost);
        hand_over(&ctx, fx.node, NO_CAUSE, 5).unwrap();
        let task = held(&fx).unwrap();
        rediagnose_lost(&ctx, std::slice::from_ref(&task), 3, 6).unwrap();
        assert_eq!(held(&fx).unwrap().group, HANDED, "already diagnosed by this build: the user decides");
        // As an older build left it.
        rediagnose_lost(&ctx, &[Task { diagnoses: 0, ..task }], 3, 7).unwrap();
        assert_eq!(held(&fx).unwrap().group, MOVING);
        let pending = fx
            .fleet
            .read(|conn| Ok(DecisionRepo::new(conn).list_for_node(fx.node)?.iter().filter(|d| d.status == DECISION_PENDING).count()))
            .unwrap();
        assert_eq!(pending, 0, "its request is withdrawn");
    }
}
