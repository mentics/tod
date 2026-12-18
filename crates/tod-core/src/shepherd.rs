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
//! 3. Moves up to [`SLOTS`] tasks from Up next, the user's "next" first, by
//!    the runner menu's own action: Start a task never started, Resume a
//!    failed or stopped one. A run stopped by its spending budget is the
//!    user's (renewing a budget spends money), so it is handed over.
//!
//! Handing over files one request on the task (protocol [`PROTOCOL`]), which
//! Resolve blockers shows, and records a lesson (`lessons`, source
//! `shepherd`) so the self-improvement process can make tod handle the case
//! itself. Answering the request gives the task back or leaves it to the user.

use std::collections::HashMap;

use anyhow::Result;
use tod_store::decisions::{DECISION_PENDING, DecisionRepo, NewDecision, REASON_BROKEN};
use tod_store::interview::InterviewCommand;
use tod_store::shepherd::{self as store, FINISHED, HANDED, LEFT, MOVING, Op, Task, UP_NEXT};
use uuid::Uuid;

use crate::next_actor::{NextActor, NodeStanding, YouReason};
use crate::runner_operator::{Ctx, Options, Verb, Who};
use crate::supervision::{Stall, Supervision};

/// The protocol of the request the Shepherd files when it hands a task over.
pub const PROTOCOL: &str = "shepherd";
/// The actor the daemon's Shepherd writes as.
pub const ACTOR: &str = store::DAEMON_ACTOR;
/// How many tasks it moves in one pass.
pub const SLOTS: usize = 3;
/// How many times it gets a task moving before it hands it to the user.
pub const TRIES: i64 = 1;

pub const GIVE_BACK: &str = "Give it back to the Shepherd";
pub const LEAVE_TO_ME: &str = "Leave it to me";

/// What to do with one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Put it in `group`, with what is happening.
    Put { node: Uuid, group: &'static str, why: Option<String>, step: String, attempts: Option<i64> },
    /// Move it with the runner menu's `verb`.
    Move { node: Uuid, verb: Verb },
    /// Hand it to the user, with why.
    HandOver { node: Uuid, why: String },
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
pub fn decide(held: &[Task], standings: &HashMap<Uuid, NodeStanding>) -> Vec<Decision> {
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
        if matches!(task.group.as_str(), LEFT | FINISHED | HANDED) {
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
                out.push(Decision::HandOver {
                    node: task.node_id,
                    why: format!("it stalled again after the Shepherd moved it. {}", stall_words(stall)),
                })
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
    for task in up_next.into_iter().take(SLOTS) {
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
                    options: vec![GIVE_BACK.into(), LEAVE_TO_ME.into()],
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
            Some(2) => Op::Leave { node: task.node_id, at: now },
            _ => continue,
        };
        ctx.fleet.interview(ACTOR, InterviewCommand::Shepherd(op))?;
    }
    Ok(())
}

/// One pass, when the Shepherd is on and not paused.
pub fn pass(ctx: &Ctx, now: i64) -> Result<Report> {
    let mut report = Report::default();
    if !ctx.fleet.read(|conn| store::state(conn))?.running() {
        return Ok(report);
    }
    let held = ctx.fleet.read(|conn| store::tasks(conn))?;
    settle_answers(ctx, &held, now)?;
    let held = ctx.fleet.read(|conn| store::tasks(conn))?;
    let standings = crate::next_actor::compute(ctx.fleet, ctx.root)?;
    for decision in decide(&held, &standings) {
        match decision {
            Decision::Put { node, group, why, step, attempts } => put(ctx, node, group, why, step, attempts, now)?,
            Decision::HandOver { node, why } => {
                hand_over(ctx, node, &why, now)?;
                report.handed.push(node);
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
        let out = decide(&[], &standings);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(matches!(&out[0], Decision::Put { node, group: UP_NEXT, .. } if *node == a));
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
        let out = decide(&tasks, &standings);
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
        let out = decide(&tasks, &standings);
        assert!(out.iter().any(|x| matches!(x, Decision::HandOver { node, .. } if *node == a)), "{out:?}");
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
        let moved: Vec<Uuid> = decide(&tasks, &standings)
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
