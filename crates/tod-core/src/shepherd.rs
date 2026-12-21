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
use tod_store::decisions::{DECISION_PENDING, DecisionRepo, NewDecision, REASON_BROKEN};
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
pub const WAIT_FOR_FIX: &str = "Wait for a fix to tod";
pub const LEAVE_TO_ME: &str = "Leave it to me";

/// What the pass knows beyond each task's standing.
#[derive(Debug, Default, Clone)]
pub struct Limits {
    /// Most tasks it moves at once.
    pub slots: usize,
    /// Tasks that spent more than the day's limit, with what they spent.
    pub over: HashMap<Uuid, String>,
    /// Tasks waiting for a fix to tod: `Some(true)` once a lesson of theirs
    /// is applied, `Some(false)` once all are declined, `None` meanwhile.
    pub fixed: HashMap<Uuid, Option<bool>>,
    /// Now (ms): a diagnosis owed longer than [`DIAGNOSIS_WAIT_MS`] is given up.
    pub now: i64,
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
    Diagnose { node: Uuid, verb: Verb },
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
            match limits.fixed.get(&task.node_id).copied().flatten() {
                Some(true) => out.push(Decision::Put {
                    node: task.node_id,
                    group: UP_NEXT,
                    why: None,
                    step: "tod was fixed: up next".into(),
                    attempts: Some(0),
                }),
                Some(false) => out.push(Decision::HandOver {
                    node: task.node_id,
                    why: "the fix to tod it waited for was declined".into(),
                }),
                None => {}
            }
            continue;
        }
        if matches!(task.group.as_str(), LEFT | FINISHED | HANDED) {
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
                let words = format!("it stalled again after the Shepherd moved it. {}", stall_words(stall));
                if let Some(found) = &task.diagnosis {
                    out.push(Decision::HandOver { node: task.node_id, why: format!("{words}\n\nDiagnosis: {found}") });
                } else if task.diagnose {
                    if limits.now - task.updated_at > DIAGNOSIS_WAIT_MS {
                        out.push(Decision::HandOver {
                            node: task.node_id,
                            why: format!("{words}\n\nIts diagnosis did not finish."),
                        });
                    }
                } else {
                    match verb_for(standing) {
                        Ok(verb) => out.push(Decision::Diagnose { node: task.node_id, verb }),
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

/// Hand `node` to the user: one pending request, a lesson, the Handed group.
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
                    question: format!("The Shepherd could not get this task moving: {why}"),
                    options: vec![GIVE_BACK.into(), WAIT_FOR_FIX.into(), LEAVE_TO_ME.into()],
                    reason: REASON_BROKEN.into(),
                    ..Default::default()
                },
            },
        )?;
    }
    // The same case on the same task is one lesson.
    let signature: String = why.chars().filter(|c| c.is_ascii_alphanumeric()).take(48).collect();
    ctx.fleet.interview(
        ACTOR,
        InterviewCommand::Lessons(tod_store::lessons::Op::AddShepherdGap {
            node,
            text: format!("The Shepherd handed this task to the user: {why}"),
            target: "tod_core::shepherd".into(),
            key: format!("shepherd:{node}:{signature}"),
        }),
    )?;
    put(ctx, node, HANDED, None, format!("Handed to you: {why}"), None, now)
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
                    repo.get_with_answers(d.id)?.and_then(|w| w.answers.last().and_then(|a| a.option))
                }
                _ => None,
            })
        })?;
        let op = match answered {
            Some(1) => Op::Put {
                node: task.node_id,
                group: UP_NEXT.into(),
                why: None,
                step: "You gave it back".into(),
                attempts: Some(0),
                at: now,
            },
            Some(2) => Op::Put {
                node: task.node_id,
                group: WAITING_FIX.into(),
                why: None,
                step: "Waiting for a fix to tod".into(),
                attempts: None,
                at: now,
            },
            Some(3) => Op::Leave { node: task.node_id, at: now },
            _ => continue,
        };
        ctx.fleet.interview(ACTOR, InterviewCommand::Shepherd(op))?;
    }
    Ok(())
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What the pass needs to know beyond the standings: the limits, who spent
/// too much in the last day, and how the fixes waited for went.
fn limits(conn: &rusqlite::Connection, state: &store::State, held: &[Task], now: i64) -> Result<Limits> {
    let mut out = Limits { slots: state.slots.max(1) as usize, now, ..Default::default() };
    let limit_micros = state.day_limit_usd.max(0) as u64 * 1_000_000;
    for task in held {
        if matches!(task.group.as_str(), LEFT | FINISHED | HANDED) {
            continue;
        }
        if task.group == WAITING_FIX {
            let lessons = tod_store::lessons::list(conn, None, Some(tod_store::lessons::SOURCE_SHEPHERD))?;
            let mine: Vec<_> = lessons.iter().filter(|l| l.node_id == task.node_id).collect();
            let fixed = if mine.iter().any(|l| l.status == tod_store::lessons::STATUS_APPLIED) {
                Some(true)
            } else if !mine.is_empty() && mine.iter().all(|l| l.status == tod_store::lessons::STATUS_DECLINED) {
                Some(false)
            } else {
                None
            };
            out.fixed.insert(task.node_id, fixed);
            continue;
        }
        let spent = tod_store::conversation_usage::node_cost_since(conn, task.node_id, now - DAY_MS)?;
        if spent.micros > limit_micros {
            out.over.insert(
                task.node_id,
                format!(
                    "it spent ${:.2} in the last day, over the ${} limit",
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

/// A cause in tod the Shepherd recorded, and the tasks it holds up.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Fix {
    pub summary: String,
    /// `new` (recorded), `grouped` (a process review has it), `applied`
    /// (fixed: `applied_ref` says where), `declined`.
    pub status: String,
    pub applied_ref: String,
    pub nodes: Vec<Uuid>,
    /// The lessons behind it, newest first.
    pub lessons: Vec<Uuid>,
}

/// The Shepherd's lessons, newest first, the same cause on several tasks as one.
pub fn fixes(conn: &rusqlite::Connection) -> Result<Vec<Fix>> {
    let mut lessons = tod_store::lessons::list(conn, None, Some(tod_store::lessons::SOURCE_SHEPHERD))?;
    lessons.sort_by_key(|l| std::cmp::Reverse(l.created_at));
    let mut out: Vec<(Option<Uuid>, Fix)> = Vec::new();
    for lesson in lessons {
        // One cause: the pattern process review grouped them under, else the words.
        let summary = lesson.summary.trim_start_matches("The Shepherd handed this task to the user: ").to_string();
        let found = out.iter_mut().find(|(pattern, fix)| match (pattern, lesson.pattern_id) {
            (Some(a), Some(b)) => *a == b,
            _ => fix.summary == summary,
        });
        match found {
            Some((_, fix)) => {
                fix.lessons.push(lesson.id);
                if !fix.nodes.contains(&lesson.node_id) {
                    fix.nodes.push(lesson.node_id);
                }
            }
            None => out.push((
                lesson.pattern_id,
                Fix { summary, status: lesson.status, applied_ref: lesson.applied_ref, nodes: vec![lesson.node_id], lessons: vec![lesson.id] },
            )),
        }
    }
    Ok(out.into_iter().map(|(_, fix)| fix).collect())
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
    let mut limits = ctx.fleet.read(|conn| limits(conn, &state, &held, now))?;
    let standings = crate::next_actor::compute(ctx.fleet, ctx.root)?;
    limits.scope = ctx.fleet.read(|conn| scope(conn, &standings))?;
    for decision in decide(&held, &standings, &limits) {
        match decision {
            Decision::Put { node, group, why, step, attempts } => put(ctx, node, group, why, step, attempts, now)?,
            Decision::HandOver { node, why } => {
                hand_over(ctx, node, &why, now)?;
                report.handed.push(node);
            }
            Decision::Diagnose { node, verb } => {
                ctx.fleet.interview(ACTOR, InterviewCommand::Shepherd(Op::Diagnose { node, at: now }))?;
                let who = Who::Shepherd("daemon".into());
                let started = crate::runner_operator::perform(ctx, node, verb, &Options::default(), &who, &mut |_| {});
                let failed = match started {
                    Ok(done) if !done.failed => None,
                    Ok(done) => Some(done.message),
                    Err(error) => Some(format!("{error:#}")),
                };
                if let Some(error) = failed {
                    let why = format!("it stalled again, and its diagnosis could not start: {error}");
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
    fn held(node: Uuid, group: &str, attempts: i64, entered_at: i64) -> Task {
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
        }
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
        assert!(out.iter().any(|x| matches!(x, Decision::Diagnose { node, verb: Verb::Resume } if *node == a)), "{out:?}");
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
        Task { node_id: node, group: group.into(), why: String::new(), step: String::new(), attempts: 0, first: false, entered_at: 0, updated_at: 0, diagnose: false, diagnosis: None }
    }

    #[test]
    fn over_the_days_limit_is_handed_over_and_slots_count_what_is_being_shepherded() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let stalled = |id| (id, NodeStanding { node_id: id, actor: NextActor::You { why: YouReason::NotStarted, since: 0 }, deferred: None, dependency_detail: None });
        let standings = HashMap::from([stalled(a), stalled(b), stalled(c)]);
        let limits = Limits {
            slots: 2,
            over: HashMap::from([(a, "it spent $50.00".to_string())]),
            fixed: HashMap::new(),
            now: 0,
            scope: None,
        };
        let out = decide(&[task(a, UP_NEXT), task(b, UP_NEXT), task(c, store::SHEPHERDING)], &standings, &limits);
        assert!(out.iter().any(|d| matches!(d, Decision::HandOver { node, .. } if *node == a)), "{out:?}");
        let moved: Vec<_> = out.iter().filter(|d| matches!(d, Decision::Move { .. })).collect();
        assert_eq!(moved.len(), 1, "one slot is taken: {out:?}");
    }

    #[test]
    fn a_task_waiting_for_a_fix_comes_back_once_it_is_applied_or_to_you_if_declined() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let limits = Limits {
            slots: 3,
            over: HashMap::new(),
            fixed: HashMap::from([(a, Some(true)), (b, Some(false)), (c, None)]),
            now: 0,
            scope: None,
        };
        let out = decide(&[task(a, WAITING_FIX), task(b, WAITING_FIX), task(c, WAITING_FIX)], &HashMap::new(), &limits);
        assert!(out.iter().any(|d| matches!(d, Decision::Put { node, group: UP_NEXT, .. } if *node == a)), "{out:?}");
        assert!(out.iter().any(|d| matches!(d, Decision::HandOver { node, .. } if *node == b)), "{out:?}");
        assert_eq!(out.len(), 2, "{out:?}");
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
    }

    impl Daemon for FakeDaemon {
        fn snapshot(&self) -> Result<Vec<RunnerState>> {
            Ok(Vec::new())
        }
        fn start(&self, node: Uuid, renew_budget: bool) -> Result<()> {
            self.calls.borrow_mut().push(format!("start {node} renew={renew_budget}"));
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

    #[test]
    fn handing_over_files_one_request_and_a_lesson_and_an_answer_gives_it_back() {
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
        assert_eq!(lessons, 1, "one lesson for the same case");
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
}
