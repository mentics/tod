//! The data root's side of self-improvement (`doc/redesign/self-improvement.md`):
//! reading an improvement item's detail, capturing a lesson, analyzing a
//! selection or a saved view, and watching metrics. All of it runs off the UI
//! thread; the rules are `tod_core::self_improvement`'s.

use std::collections::HashMap;

use tod_core::{
    collection::{Config, Item},
    self_improvement::{
        analysis,
        detail::{self, Action, Detail},
        items::{self, Id},
        metrics,
    },
};
use tod_store::{
    improvement_local::{self, Metric, Origin},
    interview::{ACTOR_USER, InterviewCommand},
    lessons,
};
use uuid::Uuid;

use super::{Backend, Session};
use crate::collection::improve::{AnalyzeArgs, Capture, WatchArgs};

fn now() -> i64 {
    tod_store::outline::now_ms()
}

/// The saved collections `wanted` names, read as collections.
fn configs(conn: &tod_store::rusqlite::Connection, wanted: &[String]) -> anyhow::Result<HashMap<String, Config>> {
    let mut out = HashMap::new();
    for saved in tod_store::saved_views::collections(conn)? {
        if !wanted.contains(&saved.id) {
            continue;
        }
        let chips = tod_core::collection::model::chips_from_value(saved.chips)
            .map_err(|error| anyhow::anyhow!("the saved collection {} cannot be read: {error}", saved.id))?;
        out.insert(saved.id.clone(), Config { id: saved.id, name: saved.name, chips });
    }
    Ok(out)
}

/// The data root's own items, as a collection reads them.
fn base_items(session: &Session, root: &std::path::Path) -> anyhow::Result<Vec<Item>> {
    let standings = tod_core::next_actor::compute(&session.fleet, root)?;
    session.fleet.read(|conn| tod_core::collection::items_of(conn, &standings))
}

/// The item ids the saved collection `view` selects now, tasks and all.
fn view_members(session: &Session, root: &std::path::Path, view: &str) -> anyhow::Result<Vec<String>> {
    let base = base_items(session, root)?;
    session.fleet.read(|conn| {
        let config = configs(conn, &[view.to_string()])?
            .remove(view)
            .ok_or_else(|| anyhow::anyhow!("the saved collection {view} no longer exists"))?;
        let extra = items::of(conn, &base, &|id| configs(conn, &[id.to_string()]).ok()?.remove(id), now())?;
        let mut everything = base;
        everything.extend(extra);
        Ok(tod_core::collection::selected(&everything, &config).into_iter().map(|id| id.to_string()).collect())
    })
}

impl Backend {
    /// The improvement items, for the collection to list beside the others.
    pub(super) fn improvement_items(
        conn: &tod_store::rusqlite::Connection,
        base: &[Item],
    ) -> anyhow::Result<Vec<Item>> {
        let wanted: Vec<String> = improvement_local::metrics(conn)?.into_iter().map(|m| m.view_id).collect();
        let configs = configs(conn, &wanted)?;
        items::of(conn, base, &|id| configs.get(id).cloned(), now())
    }

    /// The detail of an improvement item.
    pub fn improvement_detail(&self, id: String) -> tokio::task::JoinHandle<Result<Detail, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not read {id}. {error}");
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            let wanted = match items::parse(&id) {
                Some(Id::Metric(metric) | Id::Alert(metric)) => session
                    .fleet
                    .read(|conn| Ok(improvement_local::metric(conn, &metric)?.map(|m| m.view_id)))
                    .map_err(|e| fail(format!("{e:#}")))?
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            };
            let base = if wanted.is_empty() { Vec::new() } else { base_items(&session, &access.root).map_err(|e| fail(format!("{e:#}")))? };
            session
                .fleet
                .read(|conn| {
                    let configs = configs(conn, &wanted)?;
                    let members_of = |view: &str| configs.get(view).map(|config| metrics::members(&base, config));
                    detail::of(conn, &id, &detail::Context { now: now(), members_of: &members_of })?
                        .ok_or_else(|| anyhow::anyhow!("{id} is not an improvement item"))
                })
                .map_err(|e| fail(format!("{e:#}")))
        })
    }

    /// What a commit changed, in the node's checkout (runs git).
    pub fn improvement_commit(&self, node: Uuid, sha: String) -> tokio::task::JoinHandle<Result<String, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let session = access.shared().map_err(|e| format!("Could not show {sha}. {e}"))?;
            detail::commit_changes(&session.fleet, node, &sha).map_err(|e| format!("Could not show {sha}. {e:#}"))
        })
    }

    /// Record the user's lesson, and where it was captured. Returns the new lesson's item id.
    pub fn improvement_capture(&self, capture: Capture) -> tokio::task::JoinHandle<Result<String, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let session = access.shared().map_err(|e| format!("Could not record the lesson. {e}"))?;
            let origin = Origin {
                surface: capture.surface,
                key: capture.key,
                session: capture.session,
                turn: capture.turn,
                excerpt: capture.excerpt,
            };
            detail::capture(&session.fleet, &capture.item, &capture.text, origin, now())
                .map(items::lesson_id)
                .map_err(|e| format!("Could not record the lesson. {e:#}"))
        })
    }

    /// Do what the user chose on an improvement item. Returns what to tell them.
    pub fn improvement_act(&self, action: Action) -> tokio::task::JoinHandle<Result<String, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not {}. {error}", action.label().to_lowercase());
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            let fleet = &session.fleet;
            let put = |command: InterviewCommand| fleet.interview(ACTOR_USER, command).map_err(|e| fail(format!("{e:#}")));
            match &action {
                Action::Decline(id) => {
                    put(InterviewCommand::Lessons(lessons::Op::Decline { id: *id }))?;
                    Ok("Declined. Reopen it from the same place.".into())
                }
                Action::Reopen(id) => {
                    put(InterviewCommand::Lessons(lessons::Op::Reopen { id: *id }))?;
                    Ok("Reopened.".into())
                }
                Action::Repeat(id) | Action::RepeatFresh(id) => {
                    let previous = fleet
                        .read(|conn| improvement_local::analysis(conn, id))
                        .map_err(|e| fail(format!("{e:#}")))?
                        .ok_or_else(|| fail(format!("analysis {id} is gone")))?;
                    let fresh = if matches!(action, Action::RepeatFresh(_)) {
                        let view = previous
                            .source
                            .strip_prefix("view:")
                            .ok_or_else(|| fail("this analysis did not come from a saved view".into()))?;
                        Some(view_members(&session, &access.root, view).map_err(|e| fail(format!("{e:#}")))?)
                    } else {
                        None
                    };
                    let next_id = Uuid::new_v4().to_string();
                    let made = fleet
                        .read(|conn| analysis::repeat(conn, &previous, next_id, fresh, now()))
                        .map_err(|e| fail(format!("{e:#}")))?;
                    put(InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis { analysis: made.clone() }))?;
                    Ok(format!("Repeated as {}; the original and its report are kept.", items::analysis_id(&made.id)))
                }
                Action::Schedule { id, daily } => {
                    let mut found = fleet
                        .read(|conn| improvement_local::analysis(conn, id))
                        .map_err(|e| fail(format!("{e:#}")))?
                        .ok_or_else(|| fail(format!("analysis {id} is gone")))?;
                    found.every_hours = daily.then_some(24);
                    put(InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis { analysis: found }))?;
                    Ok(if *daily { "It will repeat every day on the view's fresh matches while this app is open (the daemon does not run it)." } else { "No longer repeated." }.into())
                }
                Action::DeleteAnalysis(id) => {
                    put(InterviewCommand::ImprovementLocal(improvement_local::Op::DeleteAnalysis { id: id.clone() }))?;
                    Ok("Deleted.".into())
                }
                Action::TookEffect(metric) => {
                    put(InterviewCommand::ImprovementLocal(improvement_local::Op::TookEffect { metric: metric.clone(), at: now() }))?;
                    Ok("Recorded: its version took effect now.".into())
                }
                Action::DeleteMetric(id) => {
                    put(InterviewCommand::ImprovementLocal(improvement_local::Op::DeleteMetric { id: id.clone() }))?;
                    Ok("No longer watched.".into())
                }
                Action::WatchFor(_) => Err(fail("choose the measure and the view first".into())),
            }
        })
    }

    /// Analyze `args.members`. Returns the new analysis's item id.
    pub fn improvement_analyze(&self, args: AnalyzeArgs) -> tokio::task::JoinHandle<Result<String, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not analyze. {error}");
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            let id = Uuid::new_v4().to_string();
            let at = now();
            let made = session
                .fleet
                .read(|conn| {
                    analysis::run(
                        conn,
                        id.clone(),
                        analysis::Request {
                            name: args.name,
                            source: args.source,
                            members: args.members,
                            from: None,
                            to: at,
                            parent: None,
                            every_hours: args.every_hours,
                        },
                        at,
                    )
                })
                .map_err(|e| fail(format!("{e:#}")))?;
            session
                .fleet
                .interview(ACTOR_USER, InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis { analysis: made }))
                .map_err(|e| fail(format!("{e:#}")))?;
            Ok(items::analysis_id(&id))
        })
    }

    /// Watch a metric on a saved view, its baseline the view's figure now.
    /// Returns the metric's item id.
    pub fn improvement_watch(&self, args: WatchArgs) -> tokio::task::JoinHandle<Result<String, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not watch the metric. {error}");
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            let base = base_items(&session, &access.root).map_err(|e| fail(format!("{e:#}")))?;
            let id = Uuid::new_v4().to_string();
            let at = now();
            let metric = session
                .fleet
                .read(|conn| {
                    let config = configs(conn, &[args.view.clone()])?
                        .remove(&args.view)
                        .ok_or_else(|| anyhow::anyhow!("the saved collection {} no longer exists", args.view))?;
                    let members = metrics::members(&base, &config);
                    let window = args.window_days * metrics::DAY_MS;
                    let baseline = metrics::group(conn, &args.measure, &members, at - window, at)?
                        .value
                        .ok_or_else(|| anyhow::anyhow!("the view has no data for this measure yet, so there is no baseline to compare with"))?;
                    let effective_at = match args.change {
                        Some(change) => tod_store::watch::record_for_change(conn, change)?.map(|r| r.merged_at).filter(|at| *at > 0),
                        None => None,
                    };
                    Ok(Metric {
                        id: id.clone(),
                        name: format!("{} on {}", metrics::label(&args.measure), config.name),
                        measure: args.measure.clone(),
                        view_id: args.view.clone(),
                        baseline,
                        threshold: args.threshold,
                        direction: args.direction.clone(),
                        window_days: args.window_days,
                        change_id: args.change,
                        effective_at,
                        created_at: at,
                    })
                })
                .map_err(|e| fail(format!("{e:#}")))?;
            session
                .fleet
                .interview(ACTOR_USER, InterviewCommand::ImprovementLocal(improvement_local::Op::PutMetric { metric }))
                .map_err(|e| fail(format!("{e:#}")))?;
            Ok(items::metric_id(&id))
        })
    }

    /// Run the scheduled analyses (`every_hours`) that are due, each on the
    /// fresh matches of its view. Returns how many ran. Blocks: off the UI thread.
    pub(super) fn run_due_now(&self) -> Result<usize, String> {
        let fail = |error: String| format!("Could not run the scheduled analyses. {error}");
        let access = &self.access;
        let session = access.shared().map_err(|e| fail(e.to_string()))?;
        let at = now();
        let all = session.fleet.read(|conn| improvement_local::analyses(conn)).map_err(|e| fail(format!("{e:#}")))?;
        let due: Vec<_> = analysis::due(&all, at).into_iter().cloned().collect();
        for previous in &due {
            let fresh = match previous.source.strip_prefix("view:") {
                Some(view) => Some(view_members(&session, &access.root, view).map_err(|e| fail(format!("{e:#}")))?),
                None => None,
            };
            let next_id = Uuid::new_v4().to_string();
            let made = session
                .fleet
                .read(|conn| analysis::repeat(conn, previous, next_id, fresh, at))
                .map_err(|e| fail(format!("{e:#}")))?;
            session
                .fleet
                .interview(ACTOR_USER, InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis { analysis: made }))
                .map_err(|e| fail(format!("{e:#}")))?;
        }
        Ok(due.len())
    }
}
