//! Analyze a selection or a saved view (`doc/redesign/self-improvement.md`,
//! REQ-ANALYZE-01): counts, rates and the plain findings that follow from
//! them, over the tasks, agent sessions and lessons among the items given.
//!
//! An analysis records its input (the item ids it looked at), its time window
//! and what each figure means, so it can be read later exactly as it was and
//! repeated against a later window with the same scope
//! ([`repeat`]). Every finding names the records behind it
//! ([`Example`]). No model runs: the figures are queries.

use tod_store::outline::DisplayTitle as _;
use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tod_store::{
    improvement_local::Analysis,
    lessons::{self, Lesson},
    outline::{repos::NodeRepo, uuid_blob::uuid_to_blob},
};
use uuid::Uuid;

use super::{
    items::{self, Id},
    metrics::DAY_MS,
};

/// What to analyze.
#[derive(Debug, Clone)]
pub struct Request {
    pub name: String,
    /// `selection`, or `view:<saved collection id>`.
    pub source: String,
    pub members: Vec<String>,
    pub from: Option<i64>,
    pub to: i64,
    pub parent: Option<String>,
    pub every_hours: Option<i64>,
}

/// A record behind a finding: an item to open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Example {
    pub item: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub text: String,
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LessonFigures {
    pub total: usize,
    pub by_source: BTreeMap<String, usize>,
    pub by_category: BTreeMap<String, usize>,
    pub by_status: BTreeMap<String, usize>,
    pub by_target: BTreeMap<String, usize>,
    pub applied: usize,
    /// Days from capture to applied, middle of the applied lessons.
    pub median_days_to_apply: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskFigures {
    pub tasks: usize,
    pub done: usize,
    pub send_backs: usize,
    pub requests: usize,
    pub sessions: BTreeMap<String, usize>,
    pub cost_dollars: f64,
    pub unpriced_turns: u64,
    /// Of `unpriced_turns`, by model: turns and every token they spent.
    pub unpriced: BTreeMap<String, tod_store::conversation_usage::UnpricedModel>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// The members by what they are.
    pub members: BTreeMap<String, usize>,
    pub lessons: Option<LessonFigures>,
    pub tasks: Option<TaskFigures>,
    pub findings: Vec<Finding>,
}

/// What each figure in a report means: recorded with the analysis.
pub fn definitions() -> Vec<(String, String)> {
    [
        ("Window", "records made in [from, to): lessons by when they were captured, send-backs, requests and sessions by when they began, tasks done by when they reached done"),
        ("Members", "the items given when the analysis ran, as they were then; later changes to the view do not change them"),
        ("Lessons", "improvement lessons among the members, plus those recorded on member tasks"),
        ("Median days to apply", "from a lesson's capture to the last time its status changed, for lessons now applied"),
        ("Send-backs", "times a task was sent to an earlier state"),
        ("Requests", "questions asked of the user on a task"),
        ("Sessions", "agent conversations focused on a task, by their kind"),
        ("Agent cost", "dollars of agent turns on a task; turns without a known price are counted separately and not priced"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect()
}

fn in_window(at: i64, from: Option<i64>, to: i64) -> bool {
    from.is_none_or(|from| at >= from) && at < to
}

fn bump(map: &mut BTreeMap<String, usize>, key: &str) {
    *map.entry(key.to_string()).or_default() += 1;
}

fn top(map: &BTreeMap<String, usize>) -> Option<(&String, usize)> {
    map.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|(k, v)| (k, *v))
}

fn lesson_label(lesson: &Lesson) -> String {
    let first = lesson.summary.lines().next().unwrap_or("").trim();
    first.chars().take(80).collect()
}

fn lessons_of(conn: &Connection, ids: &[Id], nodes: &[Uuid], from: Option<i64>, to: i64) -> Result<Vec<Lesson>> {
    let mut found: BTreeMap<Uuid, Lesson> = BTreeMap::new();
    for id in ids {
        if let Id::Lesson(id) = id
            && let Some(lesson) = lessons::get(conn, *id)?
        {
            found.insert(lesson.id, lesson);
        }
    }
    if !nodes.is_empty() {
        for lesson in lessons::list(conn, None, None)? {
            if nodes.contains(&lesson.node_id) {
                found.entry(lesson.id).or_insert(lesson);
            }
        }
    }
    Ok(found.into_values().filter(|lesson| in_window(lesson.created_at, from, to)).collect())
}

fn lesson_figures(found: &[Lesson]) -> LessonFigures {
    let mut figures = LessonFigures { total: found.len(), ..Default::default() };
    let mut days = Vec::new();
    for lesson in found {
        bump(&mut figures.by_source, &lesson.source);
        bump(&mut figures.by_category, &lesson.category);
        bump(&mut figures.by_status, &lesson.status);
        if !lesson.target.trim().is_empty() {
            bump(&mut figures.by_target, lesson.target.trim());
        }
        if lesson.status == lessons::STATUS_APPLIED {
            figures.applied += 1;
            days.push((lesson.updated_at - lesson.created_at).max(0) as f64 / DAY_MS as f64);
        }
    }
    days.sort_by(f64::total_cmp);
    figures.median_days_to_apply = match days.len() {
        0 => None,
        n if n % 2 == 1 => Some(days[n / 2]),
        n => Some((days[n / 2 - 1] + days[n / 2]) / 2.0),
    };
    figures
}

/// What happened on one task in the window, for the figures and for ranking
/// which tasks to show as examples.
#[derive(Default)]
struct Task {
    done: bool,
    send_backs: usize,
    requests: usize,
}

fn task_figures(conn: &Connection, nodes: &[Uuid], from: Option<i64>, to: i64) -> Result<(TaskFigures, Vec<(Uuid, Task)>)> {
    let from_value = from.unwrap_or(0);
    let mut figures = TaskFigures { tasks: nodes.len(), ..Default::default() };
    let mut per = Vec::new();
    for &node in nodes {
        let blob = uuid_to_blob(node);
        let count = |sql: &str| -> Result<usize> {
            Ok(conn.query_row(sql, params![blob, from_value, to], |row| row.get::<_, i64>(0))? as usize)
        };
        let task = Task {
            done: count(
                "SELECT COUNT(*) FROM node_timeline WHERE node_id = ?1 AND kind = 'phase' AND phase = 'done'
                 AND at >= ?2 AND at < ?3",
            )? > 0,
            send_backs: count("SELECT COUNT(*) FROM node_send_backs WHERE node_id = ?1 AND created_at >= ?2 AND created_at < ?3")?,
            requests: count("SELECT COUNT(*) FROM decisions WHERE node_id = ?1 AND created_at >= ?2 AND created_at < ?3")?,
        };
        figures.done += usize::from(task.done);
        figures.send_backs += task.send_backs;
        figures.requests += task.requests;
        let mut stmt = conn.prepare(
            "SELECT protocol, COUNT(*) FROM conversations WHERE COALESCE(focus_node_id, focus_id) = ?1
             AND created_at >= ?2 AND created_at < ?3 GROUP BY protocol",
        )?;
        for row in stmt.query_map(params![blob, from_value, to], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))? {
            let (protocol, n) = row?;
            *figures.sessions.entry(protocol).or_default() += n as usize;
        }
        let since = tod_store::conversation_usage::node_cost_since(conn, node, from_value)?;
        let until = tod_store::conversation_usage::node_cost_since(conn, node, to)?;
        let window = since.minus(&until);
        figures.cost_dollars += window.micros as f64 / 1_000_000.0;
        figures.unpriced_turns += window.unpriced_turns;
        for (model, un) in window.unpriced {
            let entry = figures.unpriced.entry(model).or_default();
            entry.turns += un.turns;
            entry.tokens += un.tokens;
        }
        per.push((node, task));
    }
    Ok((figures, per))
}

fn node_example(conn: &Connection, node: Uuid) -> Result<Example> {
    let title = NodeRepo::new(conn).get(node)?.map_or_else(|| node.to_string(), |n| n.display_title());
    Ok(Example { item: node.to_string(), label: title })
}

fn findings(
    conn: &Connection,
    found: &[Lesson],
    figures: Option<&LessonFigures>,
    tasks: Option<&TaskFigures>,
    per: &[(Uuid, Task)],
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    if let Some(figures) = figures.filter(|f| f.total > 0) {
        if let Some((source, n)) = top(&figures.by_source) {
            let examples = found
                .iter()
                .filter(|l| &l.source == source)
                .take(3)
                .map(|l| Example { item: items::lesson_id(l.id), label: lesson_label(l) })
                .collect();
            out.push(Finding { text: format!("{n} of {} lessons came from {source}.", figures.total), examples });
        }
        if let Some((target, n)) = top(&figures.by_target) {
            let examples = found
                .iter()
                .filter(|l| l.target.trim() == target)
                .take(3)
                .map(|l| Example { item: items::lesson_id(l.id), label: lesson_label(l) })
                .collect();
            out.push(Finding { text: format!("{n} lessons point at {target}."), examples });
        }
        let applied = found
            .iter()
            .filter(|l| l.status == lessons::STATUS_APPLIED)
            .take(3)
            .map(|l| Example { item: items::lesson_id(l.id), label: lesson_label(l) })
            .collect::<Vec<_>>();
        out.push(Finding {
            text: match figures.median_days_to_apply {
                Some(days) => format!(
                    "{} of {} lessons are applied; the middle one took {days:.1} days from capture.",
                    figures.applied, figures.total
                ),
                None => format!("None of the {} lessons is applied yet.", figures.total),
            },
            examples: applied,
        });
    }
    if let Some(tasks) = tasks.filter(|t| t.tasks > 0) {
        let mut ranked: Vec<&(Uuid, Task)> = per.iter().filter(|(_, t)| t.send_backs + t.requests > 0).collect();
        ranked.sort_by_key(|(_, t)| std::cmp::Reverse(t.send_backs * 2 + t.requests));
        if !ranked.is_empty() {
            let examples = ranked.iter().take(3).map(|(node, _)| node_example(conn, *node)).collect::<Result<_>>()?;
            out.push(Finding {
                text: format!(
                    "{} send-backs and {} requests across {} tasks; {} had at least one.",
                    tasks.send_backs,
                    tasks.requests,
                    tasks.tasks,
                    ranked.len()
                ),
                examples,
            });
        }
        if let Some((protocol, n)) = top(&tasks.sessions) {
            out.push(Finding {
                text: format!(
                    "{} agent sessions began in the window; {n} were {protocol}, costing ${:.2} in all.",
                    tasks.sessions.values().sum::<usize>(),
                    tasks.cost_dollars
                ),
                examples: Vec::new(),
            });
        }
    }
    Ok(out)
}

/// Run the analysis over `request.members` and make the record, not yet saved.
pub fn run(conn: &Connection, id: String, request: Request, now: i64) -> Result<Analysis> {
    let mut report = Report::default();
    let mut ids = Vec::new();
    let mut nodes = Vec::new();
    for member in &request.members {
        match items::parse(member) {
            Some(parsed) => {
                bump(&mut report.members, items::KINDS[match &parsed {
                    Id::Lesson(_) => 0,
                    Id::Pattern(_) => 1,
                    Id::Change(_) => 2,
                    Id::Analysis(_) => 3,
                    Id::Metric(_) => 4,
                    Id::Alert(_) => 5,
                }]);
                ids.push(parsed);
            }
            None => match Uuid::parse_str(member) {
                Ok(node) if NodeRepo::new(conn).get(node)?.is_some() => {
                    bump(&mut report.members, "Task");
                    nodes.push(node);
                }
                _ => bump(&mut report.members, "Other"),
            },
        }
    }
    let found = lessons_of(conn, &ids, &nodes, request.from, request.to)?;
    let figures = (!found.is_empty() || ids.iter().any(|i| matches!(i, Id::Lesson(_)))).then(|| lesson_figures(&found));
    let (task_figures, per) = if nodes.is_empty() {
        (None, Vec::new())
    } else {
        let (figures, per) = task_figures(conn, &nodes, request.from, request.to)?;
        (Some(figures), per)
    };
    report.findings = findings(conn, &found, figures.as_ref(), task_figures.as_ref(), &per)?;
    report.lessons = figures;
    report.tasks = task_figures;
    Ok(Analysis {
        id,
        name: request.name,
        parent: request.parent,
        source: request.source,
        members: request.members,
        window_from: request.from,
        window_to: request.to,
        definitions: definitions(),
        report: serde_json::to_value(&report)?,
        every_hours: request.every_hours,
        created_at: now,
    })
}

/// The report of an analysis record.
pub fn report_of(analysis: &Analysis) -> Result<Report> {
    serde_json::from_value(analysis.report.clone()).with_context(|| format!("the report of analysis {} cannot be read", analysis.id))
}

/// The same analysis against a later window: the scope (`members`, or the
/// fresh `members` a live view now selects) and definitions stay, the window
/// starts where the last one ended, and the original and its report are kept.
pub fn repeat(conn: &Connection, previous: &Analysis, id: String, members: Option<Vec<String>>, now: i64) -> Result<Analysis> {
    anyhow::ensure!(now > previous.window_to, "the last window ended at {}; there is no later window yet", super::detail::when(previous.window_to));
    let request = Request {
        name: previous.name.clone(),
        source: previous.source.clone(),
        members: members.unwrap_or_else(|| previous.members.clone()),
        from: Some(previous.window_to),
        to: now,
        parent: Some(previous.id.clone()),
        every_hours: previous.every_hours,
    };
    run(conn, id, request, now)
}

/// How long a scheduled repeat that failed waits before it is tried again.
pub const RETRY_AFTER_MS: i64 = 3_600_000;

/// The scheduled analyses (`every_hours`) whose latest run is older than
/// their period: the newest of each chain. One whose last repeat failed (in
/// `failed`: analysis id to when) waits [`RETRY_AFTER_MS`] from that failure.
pub fn due<'a>(all: &'a [Analysis], failed: &BTreeMap<String, (String, i64)>, now: i64) -> Vec<&'a Analysis> {
    let latest: Vec<&Analysis> = all
        .iter()
        .filter(|a| a.every_hours.is_some() && !all.iter().any(|other| other.parent.as_deref() == Some(a.id.as_str())))
        .collect();
    latest
        .into_iter()
        .filter(|a| now - a.created_at >= a.every_hours.unwrap_or(0) * 3_600_000)
        .filter(|a| failed.get(&a.id).is_none_or(|(_, at)| now - at >= RETRY_AFTER_MS))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::{fleet::FleetStore, lessons::SOURCE_USER};

    #[test]
    fn median_and_top_are_deterministic() {
        let mut map = BTreeMap::new();
        map.insert("b".to_string(), 2);
        map.insert("a".to_string(), 2);
        map.insert("c".to_string(), 1);
        assert_eq!(top(&map).map(|(k, v)| (k.as_str(), v)), Some(("a", 2)), "ties go to the earlier name");
        let lesson = |status: &str, days: i64| {
            let mut l = lessons_stub();
            l.status = status.into();
            l.updated_at = days * DAY_MS;
            l
        };
        let figures = lesson_figures(&[lesson("applied", 1), lesson("applied", 3), lesson("new", 9)]);
        assert_eq!(figures.applied, 2);
        assert_eq!(figures.median_days_to_apply, Some(2.0));
        assert_eq!(figures.total, 3);
    }

    fn lessons_stub() -> Lesson {
        Lesson {
            id: Uuid::new_v4(),
            node_id: Uuid::new_v4(),
            source: SOURCE_USER.into(),
            decision_id: None,
            conversation_id: None,
            send_back_id: None,
            incident_id: None,
            category: "necessary".into(),
            target: String::new(),
            summary: "s".into(),
            user_quote: String::new(),
            status: "new".into(),
            applied_ref: String::new(),
            created_at: 0,
            updated_at: 0,
            event_key: String::new(),
            run_node_id: None,
            grouped_at: None,
            pattern_id: None,
            attribution: Default::default(),
        }
    }

    #[test]
    fn due_takes_the_newest_of_a_chain_when_its_period_has_passed() {
        let base = |id: &str, parent: Option<&str>, at: i64, every: Option<i64>| Analysis {
            id: id.into(),
            name: "n".into(),
            parent: parent.map(Into::into),
            source: "view:v".into(),
            members: vec![],
            window_from: None,
            window_to: at,
            definitions: vec![],
            report: serde_json::json!({}),
            every_hours: every,
            created_at: at,
        };
        let all = vec![base("a", None, 0, Some(1)), base("b", Some("a"), 10, Some(1)), base("c", None, 0, None)];
        let none = BTreeMap::new();
        assert_eq!(due(&all, &none, 1_000).iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), Vec::<&str>::new(), "b is the newest and b is recent");
        assert_eq!(due(&all, &none, 10 + 3_600_000).iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["b"]);
        let failed = BTreeMap::from([("b".to_string(), ("why".to_string(), 10 + 3_600_000))]);
        assert!(due(&all, &failed, 10 + 3_600_000 + 1_000).is_empty(), "a failed repeat waits before trying again");
        assert_eq!(due(&all, &failed, 10 + 2 * 3_600_000).len(), 1);
    }

    #[test]
    fn an_analysis_records_its_scope_and_a_repeat_keeps_it() {
        let root = tod_test_util::scratch_dir("tod-analysis");
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .read(|conn| {
                let request = Request {
                    name: "Who asked".into(),
                    source: "selection".into(),
                    members: vec![Uuid::new_v4().to_string(), items::lesson_id(Uuid::new_v4())],
                    from: None,
                    to: 1_000,
                    parent: None,
                    every_hours: None,
                };
                let first = run(conn, "a1".into(), request, 1_000)?;
                assert_eq!(first.members.len(), 2);
                assert_eq!(first.window_to, 1_000);
                assert!(!first.definitions.is_empty());
                let report = report_of(&first)?;
                assert_eq!(report.members.get("Other"), Some(&1));
                assert_eq!(report.members.get("Lesson"), Some(&1));
                assert!(repeat(conn, &first, "a2".into(), None, 1_000).is_err(), "no later window yet");
                let again = repeat(conn, &first, "a2".into(), None, 5_000)?;
                assert_eq!(again.parent.as_deref(), Some("a1"));
                assert_eq!(again.members, first.members);
                assert_eq!(again.window_from, Some(1_000));
                assert_eq!(again.window_to, 5_000);
                Ok(())
            })
            .unwrap();
    }
}
