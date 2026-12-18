//! Metrics watched on a saved view (`doc/redesign/self-improvement.md`,
//! REQ-MEASURE-01): a measure over the tasks a collection selects, a baseline,
//! a threshold, and the comparison of the days before a change took effect with
//! the days after, each group with its size and window and the other changes
//! made nearby. Deterministic: every figure is a count or an average over what
//! the store recorded; nothing is estimated and no model runs.
//!
//! A measure the data cannot give is absent from [`MEASURES`] rather than
//! zero. Agent cost covers only the turns that reported tokens
//! (`tod_store::conversation_usage`), and says how many were unpriced, by model.

use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tod_store::{
    improvement_changes, improvement_local::Metric, outline::uuid_blob::uuid_to_blob,
};
use uuid::Uuid;

use crate::collection::{Config, Item};

pub const DAY_MS: i64 = 86_400_000;

/// A measure: its id, its label, and what the figure means.
pub const MEASURES: [(&str, &str, &str); 5] = [
    ("throughput", "Throughput", "tasks that reached done in the window, per 7 days"),
    ("cycle_time", "Cycle time", "mean days from a task's first recorded step to done, for the tasks that finished in the window"),
    ("rework", "Rework", "send-backs to an earlier state per task in the view, in the window"),
    ("interruptions", "Human interruptions", "requests asked of the user per task in the view, in the window"),
    ("cost", "Agent cost", "dollars of agent turns per task in the view, in the window (turns without a known price are counted and shown with their tokens by model, never priced)"),
];

pub fn label(measure: &str) -> &str {
    MEASURES.iter().find(|(id, ..)| *id == measure).map_or(measure, |(_, label, _)| label)
}

pub fn definition(measure: &str) -> &str {
    MEASURES.iter().find(|(id, ..)| *id == measure).map_or("", |(.., meaning)| meaning)
}

/// One comparison group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub from: i64,
    pub to: i64,
    /// Tasks in the view the figure is over.
    pub tasks: usize,
    /// What was counted (tasks done, send-backs, requests, turns).
    pub events: usize,
    pub value: Option<f64>,
    /// The tasks the figure rests on, for drilling in.
    pub supporting: Vec<Uuid>,
    /// Agent cost only: the turns in the window with no known price, which
    /// `value` leaves out, by model with their tokens.
    #[serde(default)]
    pub unpriced: std::collections::BTreeMap<String, tod_store::conversation_usage::UnpricedModel>,
}

impl Group {
    /// Turns with no known price in the window (agent cost only).
    pub fn unpriced_turns(&self) -> u64 {
        self.unpriced.values().map(|u| u.turns).sum()
    }

    /// `37 turns on gpt-6.2-sol (1.2M tokens) with no known price`, per model.
    pub fn unpriced_lines(&self) -> Vec<String> {
        let spent = tod_store::conversation_usage::Spent {
            unpriced_turns: self.unpriced_turns(),
            unpriced: self.unpriced.clone(),
            ..Default::default()
        };
        spent.unpriced_lines()
    }
}

/// A change made near the comparison, that might also explain it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Concurrent {
    pub change: Uuid,
    pub target: String,
    pub mechanism: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluated {
    /// The latest window: ending now.
    pub current: Group,
    pub breached: bool,
    /// The groups either side of the change, once its version took effect.
    pub before: Option<Group>,
    pub after: Option<Group>,
    pub concurrent: Vec<Concurrent>,
}

/// The tasks `config` selects among `base`.
pub fn members(base: &[Item], config: &Config) -> Vec<Uuid> {
    let tasks: Vec<Item> = base.iter().filter(|item| item.kind == "Task").cloned().collect();
    crate::collection::selected(&tasks, config).into_iter().filter_map(|id| Uuid::parse_str(&id).ok()).collect()
}

fn count_in(conn: &Connection, sql: &str, node: Uuid, from: i64, to: i64) -> Result<i64> {
    Ok(conn.query_row(sql, params![uuid_to_blob(node), from, to], |row| row.get(0))?)
}

/// The figure for `measure` over `members` in `[from, to)`.
pub fn group(conn: &Connection, measure: &str, members: &[Uuid], from: i64, to: i64) -> Result<Group> {
    let mut supporting = Vec::new();
    let mut events = 0usize;
    let mut cycle_days = 0f64;
    let mut micros = 0u64;
    let mut unpriced = tod_store::conversation_usage::Spent::default();
    for &node in members {
        let found = match measure {
            "throughput" | "cycle_time" => {
                let done = count_in(
                    conn,
                    "SELECT COUNT(*) FROM node_timeline WHERE node_id = ?1 AND kind = 'phase' AND phase = 'done'
                     AND at >= ?2 AND at < ?3",
                    node,
                    from,
                    to,
                )?;
                if done > 0 && measure == "cycle_time" {
                    let started: i64 = conn.query_row(
                        "SELECT MIN(at) FROM node_timeline WHERE node_id = ?1",
                        [uuid_to_blob(node)],
                        |row| row.get(0),
                    )?;
                    let finished: i64 = conn.query_row(
                        "SELECT MAX(at) FROM node_timeline WHERE node_id = ?1 AND kind = 'phase' AND phase = 'done'
                         AND at >= ?2 AND at < ?3",
                        params![uuid_to_blob(node), from, to],
                        |row| row.get(0),
                    )?;
                    cycle_days += (finished - started) as f64 / DAY_MS as f64;
                }
                i64::from(done > 0)
            }
            "rework" => count_in(
                conn,
                "SELECT COUNT(*) FROM node_send_backs WHERE node_id = ?1 AND created_at >= ?2 AND created_at < ?3",
                node,
                from,
                to,
            )?,
            "interruptions" => count_in(
                conn,
                "SELECT COUNT(*) FROM decisions WHERE node_id = ?1 AND created_at >= ?2 AND created_at < ?3",
                node,
                from,
                to,
            )?,
            "cost" => {
                let since = tod_store::conversation_usage::node_cost_since(conn, node, from)?;
                let until = tod_store::conversation_usage::node_cost_since(conn, node, to)?;
                let window = since.minus(&until);
                micros += window.micros;
                let turns = window.turns as i64;
                unpriced.add(&window);
                turns
            }
            other => bail!("`{other}` is not a measure ({})", MEASURES.map(|(id, ..)| id).join(", ")),
        };
        if found > 0 {
            events += found as usize;
            supporting.push(node);
        }
    }
    let tasks = members.len();
    let days = ((to - from) as f64 / DAY_MS as f64).max(f64::EPSILON);
    let value = match measure {
        "throughput" => Some(events as f64 / days * 7.0),
        "cycle_time" => (events > 0).then(|| cycle_days / events as f64),
        "cost" => (tasks > 0).then(|| micros as f64 / 1_000_000.0 / tasks as f64),
        _ => (tasks > 0).then(|| events as f64 / tasks as f64),
    };
    Ok(Group { from, to, tasks, events, value, supporting, unpriced: unpriced.unpriced })
}

/// Whether `value` is past the metric's threshold.
pub fn breaches(metric: &Metric, value: f64) -> bool {
    match metric.direction.as_str() {
        "above" => value > metric.threshold,
        _ => value < metric.threshold,
    }
}

/// The metric now, and before and after the change when its version took
/// effect (`effective_at`). The groups are `window_days` long each; the
/// after group ends at the earlier of now and one window past the change.
pub fn evaluate(conn: &Connection, metric: &Metric, members: &[Uuid], now: i64) -> Result<Evaluated> {
    let window = metric.window_days * DAY_MS;
    let current = group(conn, &metric.measure, members, now - window, now)?;
    let breached = current.value.is_some_and(|value| breaches(metric, value));
    let (mut before, mut after, mut concurrent) = (None, None, Vec::new());
    if let Some(effective) = metric.effective_at {
        before = Some(group(conn, &metric.measure, members, effective - window, effective)?);
        after = Some(group(conn, &metric.measure, members, effective, now.min(effective + window).max(effective))?);
        concurrent = improvement_changes::recent(conn, None, 1000)?
            .into_iter()
            .filter(|change| Some(change.id) != metric.change_id)
            .filter(|change| change.created_at >= effective - window && change.created_at < effective + window)
            .map(|change| Concurrent {
                change: change.id,
                target: change.draft.target,
                mechanism: change.draft.mechanism.name().to_string(),
                at: change.created_at,
            })
            .collect();
    }
    Ok(Evaluated { current, breached, before, after, concurrent })
}

fn number(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.2}"),
        None => "no data".into(),
    }
}

/// One line for the item list and the title: the measure, its latest value
/// and the threshold.
pub fn summary(metric: &Metric, evaluated: Option<&Evaluated>) -> String {
    let now = match evaluated {
        Some(evaluated) => format!("now {} over {} tasks", number(evaluated.current.value), evaluated.current.tasks),
        None => "its view is gone".to_string(),
    };
    format!(
        "{}: {now}; baseline {}, alert when {} {}",
        label(&metric.measure),
        number(Some(metric.baseline)),
        metric.direction,
        number(Some(metric.threshold)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::fleet::FleetStore;

    fn metric(direction: &str, threshold: f64) -> Metric {
        Metric {
            id: "m".into(),
            name: "Rework".into(),
            measure: "rework".into(),
            view_id: "v".into(),
            baseline: 1.0,
            threshold,
            direction: direction.into(),
            window_days: 7,
            change_id: None,
            effective_at: None,
            created_at: 0,
        }
    }

    #[test]
    fn a_threshold_is_past_in_its_direction() {
        assert!(breaches(&metric("above", 2.0), 2.5));
        assert!(!breaches(&metric("above", 2.0), 2.0));
        assert!(breaches(&metric("below", 2.0), 1.5));
        assert!(!breaches(&metric("below", 2.0), 2.5));
    }

    #[test]
    fn an_unknown_measure_is_refused_and_an_empty_view_has_no_value() {
        let root = tod_test_util::scratch_dir("tod-metrics");
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .read(|conn| {
                assert!(group(conn, "luck", &[Uuid::new_v4()], 0, DAY_MS).is_err());
                let none = group(conn, "rework", &[], 0, DAY_MS)?;
                assert_eq!(none.value, None);
                let throughput = group(conn, "throughput", &[], 0, 7 * DAY_MS)?;
                assert_eq!(throughput.value, Some(0.0));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn every_measure_has_a_label_and_a_definition() {
        for (id, label_text, meaning) in MEASURES {
            assert_eq!(label(id), label_text);
            assert!(!meaning.is_empty());
            assert_eq!(definition(id), meaning);
        }
    }
}
