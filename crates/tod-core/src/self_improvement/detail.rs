//! What the inspector shows for an improvement item
//! (`doc/redesign/self-improvement.md`): the evidence behind a lesson, pattern,
//! change, analysis or metric, each line followable to the record it came from,
//! and the actions the user has on it. Plain data, so the app draws it with
//! one renderer and the rules are tested without a window.
//!
//! Reads only; the writes are `tod_store` ops the app sends off the UI thread
//! ([`Action`]). Running git for a commit's changes is [`commit_changes`], also
//! off the UI thread.

use tod_store::outline::DisplayTitle as _;
use anyhow::{Context as _, Result, bail};
use rusqlite::Connection;
use tod_store::{
    decisions::DecisionRepo,
    fleet::FleetStore,
    improvement_changes::{self, Change},
    improvement_local::{self, Analysis, Metric},
    interview::{ACTOR_USER, InterviewCommand},
    lessons::{self, Lesson},
    outline::repos::NodeRepo,
    patterns,
    watch::{self, Cohort},
};
use uuid::Uuid;

use super::{
    analysis, is_commit_ref,
    items::{self, Id},
    metrics::{self, Evaluated, Group},
};

/// Where a line leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// An item in the collection: a task by its uuid, or an improvement item.
    Item(String),
    /// The conversation about `item`, at the session and message a lesson was
    /// captured in.
    Chat { item: String, session: Option<String>, turn: Option<i64>, excerpt: String },
    /// What a commit changed, in the node's checkout.
    Commit { node: Uuid, sha: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub label: String,
    pub text: String,
    pub link: Option<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    pub lines: Vec<Line>,
}

/// What the user can do with the item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Decline(Uuid),
    Reopen(Uuid),
    /// Run the analysis again against a later window, same members.
    Repeat(String),
    /// The same, with the members a live view now selects.
    RepeatFresh(String),
    DeleteAnalysis(String),
    /// Repeat the analysis every day on its view's fresh matches, or stop.
    Schedule { id: String, daily: bool },
    /// Record that the version carrying the change took effect now.
    TookEffect(String),
    DeleteMetric(String),
    /// Watch a metric for this change (the app asks for the measure, view and
    /// threshold).
    WatchFor(Uuid),
    /// Reverse an Activity entry's change (a `conversation_actions` id), as
    /// the change set's reverse does: refused, naming what, when something
    /// changed it since.
    Reverse(i64),
    /// Make a task that acts on one finding of an analysis (`finding` is its
    /// position in the report), or on a pattern (`None`), linked to it.
    TaskFromFinding { item: String, finding: Option<usize>, text: String },
}

impl Action {
    pub fn label(&self) -> String {
        if let Self::TaskFromFinding { text, .. } = self {
            return format!("Create an improvement task: {}", short(text, 60));
        }
        match self {
            Self::Decline(_) => "Decline this lesson".into(),
            Self::Reopen(_) => "Reopen this lesson".into(),
            Self::Repeat(_) => "Repeat with a later window".into(),
            Self::RepeatFresh(_) => "Repeat on the view's fresh matches".into(),
            Self::DeleteAnalysis(_) => "Delete this analysis".into(),
            Self::Schedule { daily: true, .. } => "Repeat every day on the view's fresh matches".into(),
            Self::Schedule { daily: false, .. } => "Stop repeating it every day".into(),
            Self::TookEffect(_) => "Its version took effect now".into(),
            Self::DeleteMetric(_) => "Stop watching this metric".into(),
            Self::WatchFor(_) => "Watch a metric for this change".into(),
            Self::Reverse(_) => "Reverse this change".into(),
            Self::TaskFromFinding { .. } => unreachable!("handled above"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detail {
    pub sections: Vec<Section>,
    pub actions: Vec<Action>,
}

/// What a metric's or alert's detail needs from the app: the tasks a saved
/// view selects now.
pub struct Context<'a> {
    pub now: i64,
    pub members_of: &'a dyn Fn(&str) -> Option<Vec<Uuid>>,
}

/// `2026-12-18 14:03`, in UTC.
pub fn when(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map_or_else(|| ms.to_string(), |at| at.format("%Y-%m-%d %H:%M").to_string())
}

fn line(label: &str, text: impl Into<String>) -> Line {
    Line { label: label.into(), text: text.into(), link: None }
}

fn linked(label: &str, text: impl Into<String>, link: Link) -> Line {
    Line { label: label.into(), text: text.into(), link: Some(link) }
}

fn section(heading: &str, lines: Vec<Line>) -> Option<Section> {
    (!lines.is_empty()).then(|| Section { heading: heading.into(), lines })
}

fn node_title(conn: &Connection, node: Uuid) -> Result<String> {
    Ok(NodeRepo::new(conn).get(node)?.map_or_else(|| format!("{node} (deleted)"), |n| n.display_title()))
}

fn short(text: &str, longest: usize) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    first.chars().take(longest).collect()
}

fn group_line(label: &str, group: &Group, measure: &str) -> Line {
    let mut value = group.value.map_or("no data".to_string(), |v| format!("{v:.2}"));
    if group.unpriced_turns() > 0 {
        value = format!("{value} + {} unpriced", group.unpriced_turns());
    }
    let unpriced = group.unpriced_lines();
    line(
        label,
        format!(
            "{value}, over {} tasks ({} {}), {} to {}{}",
            group.tasks,
            group.events,
            match measure {
                "throughput" | "cycle_time" => "done",
                "rework" => "send-backs",
                "interruptions" => "requests",
                _ => "turns",
            },
            when(group.from),
            when(group.to),
            if unpriced.is_empty() { String::new() }
            else { format!("; plus {}", unpriced.join("; plus ")) },
        ),
    )
}

fn cohort(c: &Cohort) -> String {
    format!(
        "{} nodes, {} cases (rate {:.2}), {:.0} opening tokens each, through {}",
        c.nodes,
        c.cases,
        c.rate(),
        c.mean_tokens(),
        when(c.through)
    )
}

fn lesson_detail(conn: &Connection, lesson: &Lesson) -> Result<Detail> {
    let mut facts = vec![
        line("Source", &lesson.source),
        line("Category", &lesson.category),
        line("Status", &lesson.status),
        line("Captured", when(lesson.created_at)),
    ];
    if !lesson.target.trim().is_empty() {
        facts.push(line("Target", lesson.target.trim()));
    }
    if let Some(phase) = &lesson.attribution.origin_phase {
        facts.push(line("Went wrong in", phase));
    }
    if let Some(cause) = &lesson.attribution.cause {
        facts.push(line("Cause", cause));
    }
    let mut evidence = vec![linked(
        "Recorded on",
        node_title(conn, lesson.node_id)?,
        Link::Item(lesson.node_id.to_string()),
    )];
    match improvement_local::origin(conn, lesson.id)? {
        Some(origin) if origin.surface == "chat" => evidence.push(linked(
            "Captured in a conversation",
            match origin.turn {
                Some(turn) => format!("message {turn}: {}", short(&origin.excerpt, 160)),
                None => short(&origin.excerpt, 160),
            },
            Link::Chat {
                item: origin.key.clone(),
                session: (!origin.session.is_empty()).then(|| origin.session.clone()),
                turn: origin.turn,
                excerpt: origin.excerpt.clone(),
            },
        )),
        Some(origin) => evidence.push(linked("Captured from an item", short(&origin.excerpt, 160), Link::Item(origin.key))),
        None => {}
    }
    if let Some(decision) = lesson.decision_id.and_then(|id| DecisionRepo::new(conn).get(id).transpose()).transpose()? {
        evidence.push(linked("The request", short(&decision.question, 160), Link::Item(decision.node_id.to_string())));
    }
    if let Some(conversation) = lesson.conversation_id {
        evidence.push(linked(
            "The session",
            conversation.to_string(),
            Link::Chat {
                item: lesson.node_id.to_string(),
                session: Some(conversation.to_string()),
                turn: None,
                excerpt: String::new(),
            },
        ));
    }
    if let Some(id) = lesson.send_back_id {
        evidence.push(line("The send-back", id.to_string()));
    }
    if let Some(id) = lesson.incident_id {
        evidence.push(line("The incident", id.to_string()));
    }
    if let Some(run) = lesson.run_node_id {
        evidence.push(linked("Taken in by the process review", node_title(conn, run)?, Link::Item(run.to_string())));
    }
    if let Some(pattern) = lesson.pattern_id
        && let Some(found) = patterns::get(conn, pattern)?
    {
        evidence.push(linked("Part of the pattern", found.title, Link::Item(items::pattern_id(pattern))));
    }
    let mut applied = Vec::new();
    let reference = lesson.applied_ref.trim();
    if lesson.status == lessons::STATUS_APPLIED && !reference.is_empty() {
        if is_commit_ref(reference) {
            let run = lesson.run_node_id.unwrap_or(lesson.node_id);
            applied.push(linked(
                "Applied by commit",
                reference,
                Link::Commit { node: run, sha: reference.to_string() },
            ));
            for change in improvement_changes::recent(conn, None, 1000)?.iter().filter(|c| c.draft.commit == reference) {
                applied.push(linked("The change", short(&change.draft.expects, 120), Link::Item(items::change_id(change.id))));
            }
        } else if let Some(node) = NodeRepo::new(conn).get_by_slug(reference)? {
            applied.push(linked("Applied by node", node.display_title(), Link::Item(node.id.to_string())));
        } else {
            applied.push(line("Applied", reference));
        }
    }
    let actions = match lesson.status.as_str() {
        lessons::STATUS_DECLINED => vec![Action::Reopen(lesson.id)],
        lessons::STATUS_APPLIED => Vec::new(),
        _ => vec![Action::Decline(lesson.id)],
    };
    Ok(Detail {
        sections: [section("Lesson", facts), section("Evidence", evidence), section("Applied", applied)].into_iter().flatten().collect(),
        actions,
    })
}

fn pattern_detail(conn: &Connection, id: Uuid) -> Result<Detail> {
    let (pattern, history) = patterns::history(conn, id)?;
    let mut facts = vec![
        line("Target", &pattern.target),
        line("Cause", &pattern.cause),
        line("Status", &pattern.status),
    ];
    if !pattern.platforms.is_empty() {
        facts.push(line("Platforms", pattern.platforms.join(", ")));
    }
    if let (Some(first), Some(last)) = (pattern.first_case, pattern.last_case) {
        facts.push(line("Cases", format!("{} to {}", when(first), when(last))));
    }
    let mut evidence = Vec::new();
    let mut sessions = Vec::new();
    for item in history.iter().take(30) {
        evidence.push(linked(
            &item.lesson.source,
            short(&item.lesson.summary, 140),
            Link::Item(items::lesson_id(item.lesson.id)),
        ));
        for case in item.sessions.iter().take(3) {
            sessions.push(linked(
                "Session",
                format!("{} on {}", case.conversation, node_title(conn, case.node)?),
                Link::Chat {
                    item: case.node.to_string(),
                    session: Some(case.conversation.to_string()),
                    turn: None,
                    excerpt: String::new(),
                },
            ));
        }
    }
    let changes = improvement_changes::recent(conn, None, 1000)?
        .into_iter()
        .filter(|c| c.draft.pattern == pattern.id)
        .map(|c| {
            linked(
                c.draft.mechanism.name(),
                format!("{} ({})", short(&c.draft.expects, 120), c.verdict.as_deref().unwrap_or("watching")),
                Link::Item(items::change_id(c.id)),
            )
        })
        .collect();
    Ok(Detail {
        sections: [
            section("Pattern", facts),
            section("Lessons behind it", evidence),
            section("Sessions behind it", sessions),
            section("Changes made for it", changes),
            section("Tasks made from it", task_lines(conn, &items::pattern_id(id))?),
        ]
        .into_iter()
        .flatten()
        .collect(),
        actions: vec![Action::TaskFromFinding {
            item: items::pattern_id(id),
            finding: None,
            text: pattern_finding(&pattern),
        }],
    })
}

fn change_detail(conn: &Connection, change: &Change) -> Result<Detail> {
    let draft = &change.draft;
    let mut facts = vec![
        line("Mechanism", draft.mechanism.name()),
        line("Target", &draft.target),
        line("Expects", &draft.expects),
        line("Stronger options ruled out", &draft.stronger_ruled_out),
        line("Recorded", when(change.created_at)),
        line("Verdict", change.verdict.as_deref().unwrap_or("still being watched")),
    ];
    if let Some(version) = &change.context_version_after {
        facts.push(line("Took effect in version", version));
    }
    if let Some(tokens) = change.tokens_delta {
        facts.push(line("Opening size change", format!("{tokens:+} tokens")));
    }
    if let Some(rules) = change.rules_delta {
        facts.push(line("Rules change", format!("{rules:+}")));
    }
    let mut evidence = vec![linked("Commit", &draft.commit, Link::Commit { node: draft.run, sha: draft.commit.clone() })];
    evidence.push(linked("Made by the process review", node_title(conn, draft.run)?, Link::Item(draft.run.to_string())));
    if let Some(pattern) = patterns::get(conn, draft.pattern)? {
        evidence.push(linked("For the pattern", pattern.title, Link::Item(items::pattern_id(draft.pattern))));
    }
    for lesson in &draft.evidence {
        if let Some(found) = lessons::get(conn, *lesson)? {
            evidence.push(linked("Lesson", short(&found.summary, 140), Link::Item(items::lesson_id(found.id))));
        }
    }
    if let Some(other) = draft.contradicts {
        evidence.push(linked("Contradicts the change", other.to_string(), Link::Item(items::change_id(other))));
    }
    let mut measured = Vec::new();
    let mut concurrent = Vec::new();
    if let Some(record) = watch::record_for_change(conn, change.id)? {
        for (platform, observation) in &record.platforms {
            measured.push(line(
                &format!("{platform} · {}", observation.phase),
                format!("{}", observation.verdict.as_str()),
            ));
            measured.push(line("Before", cohort(&observation.before)));
            measured.push(line("After", cohort(&observation.after)));
        }
        if record.merged_at > 0 {
            measured.push(line("Took effect", when(record.merged_at)));
        }
        let day = metrics::DAY_MS;
        let centre = if record.merged_at > 0 { record.merged_at } else { change.created_at };
        for other in improvement_changes::recent(conn, None, 1000)? {
            if other.id != change.id && other.created_at >= centre - 14 * day && other.created_at < centre + 14 * day {
                concurrent.push(linked(
                    other.draft.mechanism.name(),
                    format!("{} on {}", short(&other.draft.expects, 100), other.draft.target),
                    Link::Item(items::change_id(other.id)),
                ));
            }
        }
    }
    let watched: Vec<Line> = improvement_local::metrics(conn)?
        .into_iter()
        .filter(|m| m.change_id == Some(change.id))
        .map(|m| linked(metrics::label(&m.measure), m.name.clone(), Link::Item(items::metric_id(&m.id))))
        .collect();
    Ok(Detail {
        sections: [
            section("Change", facts),
            section("Evidence", evidence),
            section("Measured effect", measured),
            section("Other changes within 14 days of it", concurrent),
            section("Metrics watching it", watched),
        ]
        .into_iter()
        .flatten()
        .collect(),
        actions: vec![Action::WatchFor(change.id)],
    })
}

fn analysis_detail(conn: &Connection, found: &Analysis) -> Result<Detail> {
    let report = analysis::report_of(found)?;
    let mut input = vec![
        line("Source", &found.source),
        line("Members", format!("{} items, as they were when it ran", found.members.len())),
        line(
            "Window",
            match found.window_from {
                Some(from) => format!("{} to {}", when(from), when(found.window_to)),
                None => format!("everything up to {}", when(found.window_to)),
            },
        ),
        line("Run", when(found.created_at)),
    ];
    if let Some(hours) = found.every_hours {
        input.push(line("Repeats", format!("every {hours} hours on the view's fresh matches")));
    }
    if let Some((error, at)) = improvement_local::repeat_failures(conn)?.remove(&found.id) {
        input.push(line("Last repeat failed", format!("{} ({error}); it is tried again an hour later", when(at))));
    }
    if let Some(parent) = &found.parent {
        input.push(linked("Repeats", "the earlier analysis, with its report kept", Link::Item(items::analysis_id(parent))));
    }
    let later: Vec<Line> = improvement_local::analyses(conn)?
        .into_iter()
        .filter(|a| a.parent.as_deref() == Some(found.id.as_str()))
        .map(|a| linked("Repeated", format!("up to {}", when(a.window_to)), Link::Item(items::analysis_id(&a.id))))
        .collect();
    let mut figures = Vec::new();
    for (kind, n) in &report.members {
        figures.push(line("Members", format!("{n} {kind}")));
    }
    if let Some(l) = &report.lessons {
        figures.push(line("Lessons", format!("{} ({} applied)", l.total, l.applied)));
        for (name, map) in [("By source", &l.by_source), ("By category", &l.by_category), ("By status", &l.by_status)] {
            if !map.is_empty() {
                figures.push(line(name, map.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")));
            }
        }
        if let Some(days) = l.median_days_to_apply {
            figures.push(line("Median days to apply", format!("{days:.1}")));
        }
    }
    if let Some(t) = &report.tasks {
        figures.push(line("Tasks", format!("{} ({} reached done in the window)", t.tasks, t.done)));
        figures.push(line("Send-backs", t.send_backs.to_string()));
        figures.push(line("Requests", t.requests.to_string()));
        if !t.sessions.is_empty() {
            figures.push(line("Sessions", t.sessions.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")));
        }
        figures.push(line(
            "Agent cost",
            format!("${:.2}{}", t.cost_dollars, if t.unpriced_turns > 0 { format!(" + {} unpriced", t.unpriced_turns) } else { String::new() }),
        ));
        for (model, un) in &t.unpriced {
            figures.push(line(
                "Unpriced",
                format!(
                    "{} turn{} on {model} ({} tokens) with no known price",
                    un.turns,
                    if un.turns == 1 { "" } else { "s" },
                    tod_store::conversation_usage::format_tokens(un.tokens)
                ),
            ));
        }
    }
    let mut findings = Vec::new();
    for finding in &report.findings {
        findings.push(line("Finding", &finding.text));
        for example in &finding.examples {
            findings.push(linked("Example", &example.label, Link::Item(example.item.clone())));
        }
    }
    let definitions = found.definitions.iter().map(|(k, v)| line(k, v)).collect();
    let mut actions = vec![Action::Repeat(found.id.clone())];
    if found.source.starts_with("view:") {
        actions.push(Action::RepeatFresh(found.id.clone()));
        actions.push(Action::Schedule { id: found.id.clone(), daily: found.every_hours.is_none() });
    }
    for (n, finding) in report.findings.iter().enumerate() {
        actions.push(Action::TaskFromFinding { item: items::analysis_id(&found.id), finding: Some(n), text: finding.text.clone() });
    }
    actions.push(Action::DeleteAnalysis(found.id.clone()));
    Ok(Detail {
        sections: [
            section("Input", input),
            section("Findings", findings),
            section("Tasks made from findings", task_lines(conn, &items::analysis_id(&found.id))?),
            section("Figures", figures),
            section("Later runs", later),
            section("Definitions", definitions),
        ]
        .into_iter()
        .flatten()
        .collect(),
        actions,
    })
}

fn metric_detail(conn: &Connection, metric: &Metric, members: Option<Vec<Uuid>>, now: i64, alert: bool) -> Result<Detail> {
    let mut facts = vec![
        line("Measure", metrics::label(&metric.measure)),
        line("Means", metrics::definition(&metric.measure)),
        line("View", &metric.view_id),
        line("Baseline", format!("{:.2}", metric.baseline)),
        line("Alert when", format!("{} {:.2}", metric.direction, metric.threshold)),
        line("Each group", format!("{} days", metric.window_days)),
    ];
    if let Some(change) = metric.change_id {
        facts.push(linked("Linked change", change.to_string(), Link::Item(items::change_id(change))));
    }
    if let Some(at) = metric.effective_at {
        facts.push(line("Its version took effect", when(at)));
    }
    let Some(members) = members else {
        facts.push(line("Its view", "is gone: choose another by creating the metric again"));
        return Ok(Detail { sections: vec![Section { heading: "Metric".into(), lines: facts }], actions: vec![Action::DeleteMetric(metric.id.clone())] });
    };
    let evaluated: Evaluated = metrics::evaluate(conn, metric, &members, now)?;
    let mut latest = vec![group_line("Latest", &evaluated.current, &metric.measure)];
    if evaluated.breached {
        latest.push(line("Alert", format!("past the threshold ({} {:.2})", metric.direction, metric.threshold)));
    }
    let mut behind = Vec::new();
    for node in evaluated.current.supporting.iter().take(12) {
        behind.push(linked("Task", node_title(conn, *node)?, Link::Item(node.to_string())));
    }
    let mut comparison = Vec::new();
    if let (Some(before), Some(after)) = (&evaluated.before, &evaluated.after) {
        comparison.push(group_line("Before", before, &metric.measure));
        comparison.push(group_line("After", after, &metric.measure));
        if let (Some(b), Some(a)) = (before.value, after.value) {
            comparison.push(line("Difference", format!("{:+.2}", a - b)));
        }
        if after.to < now.min(after.from + metric.window_days * metrics::DAY_MS) {
            comparison.push(line("Note", "the after group is still filling"));
        }
    } else {
        comparison.push(line("Compare", "record when the change's version took effect to compare before and after"));
    }
    let concurrent = evaluated
        .concurrent
        .iter()
        .map(|c| linked(&c.mechanism, format!("{} at {}", c.target, when(c.at)), Link::Item(items::change_id(c.change))))
        .collect();
    let mut actions = vec![Action::DeleteMetric(metric.id.clone())];
    if metric.effective_at.is_none() {
        actions.insert(0, Action::TookEffect(metric.id.clone()));
    }
    Ok(Detail {
        sections: [
            section("Metric", facts),
            section("Now", latest),
            section("Before and after", comparison),
            section("Other changes nearby that might explain it", concurrent),
            section(if alert { "The tasks behind this alert" } else { "The tasks behind the latest figure" }, behind),
        ]
        .into_iter()
        .flatten()
        .collect(),
        actions,
    })
}

/// The detail of the improvement item `id`; `None` when `id` is not one.
pub fn of(conn: &Connection, id: &str, context: &Context<'_>) -> Result<Option<Detail>> {
    let Some(parsed) = items::parse(id) else { return Ok(None) };
    let gone = || anyhow::anyhow!("{id} is no longer in the data");
    Ok(Some(match parsed {
        Id::Lesson(lesson) => lesson_detail(conn, &lessons::get(conn, lesson)?.ok_or_else(gone)?)?,
        Id::Pattern(pattern) => pattern_detail(conn, pattern)?,
        Id::Change(change) => change_detail(conn, &improvement_changes::get(conn, change)?.ok_or_else(gone)?)?,
        Id::Analysis(analysis) => analysis_detail(conn, &improvement_local::analysis(conn, &analysis)?.ok_or_else(gone)?)?,
        Id::Metric(ref metric) | Id::Alert(ref metric) => {
            let alert = matches!(parsed, Id::Alert(_));
            let found = improvement_local::metric(conn, metric)?.ok_or_else(gone)?;
            let members = (context.members_of)(&found.view_id);
            metric_detail(conn, &found, members, context.now, alert)?
        }
    }))
}

/// The tasks made from the findings of `source`, each followable.
fn task_lines(conn: &Connection, source: &str) -> Result<Vec<Line>> {
    improvement_local::tasks_for(conn, source)?
        .into_iter()
        .map(|link| {
            Ok(linked(
                "Task",
                format!("{} (for: {})", node_title(conn, link.task)?, short(&link.finding, 100)),
                Link::Item(link.task.to_string()),
            ))
        })
        .collect()
}

/// A pattern's words as a finding: what went wrong and where.
fn pattern_finding(pattern: &patterns::Pattern) -> String {
    format!("{} (target: {})", pattern.cause, pattern.target)
}

/// Make a task that acts on a finding, below the task the finding is about
/// (the same parent and list, right after it), with Spec and Lifecycle, the
/// finding's words as its details, and a link back so the finding shows it.
/// Deterministic: no model. Writes as the user; off the UI thread.
pub fn create_task(fleet: &FleetStore, item: &str, finding: Option<usize>) -> Result<Uuid> {
    use tod_store::outline::{Capability, CreatePosition, EXTRA_CONTENT_DETAILS, OutlineMutation, repos::OutlineRepo};
    let (anchor, text) = fleet.read(|conn| {
        let text = match items::parse(item) {
            Some(Id::Analysis(id)) => {
                let found = improvement_local::analysis(conn, &id)?.context("that analysis is gone")?;
                let report = analysis::report_of(&found)?;
                let n = finding.context("name which finding of the analysis the task is for")?;
                report.findings.get(n).with_context(|| format!("the analysis has no finding {}", n + 1))?.text.clone()
            }
            Some(Id::Pattern(id)) => pattern_finding(&patterns::history(conn, id)?.0),
            _ => bail!("only a finding of an analysis or a pattern can have a task made from it"),
        };
        Ok((node_for(conn, item)?, text))
    })?;
    let entry = fleet
        .read(|conn| OutlineRepo::new(conn).get_entry(anchor))?
        .with_context(|| format!("the task {anchor} the finding is about has no outline entry"))?;
    let task = Uuid::new_v4();
    let title = format!("Improve: {}", short(&text, 80));
    let commands = [
        OutlineMutation::CreateNode {
            node_id: Some(task),
            list_id: entry.list_id,
            parent_id: entry.parent_id,
            anchor_id: Some(anchor),
            position: CreatePosition::Below,
            title,
        },
        OutlineMutation::EnableCapabilities { node_id: task, capabilities: vec![Capability::Spec, Capability::Lifecycle] },
        OutlineMutation::SetExtraContent {
            node_id: task,
            content_type: EXTRA_CONTENT_DETAILS.to_string(),
            body: format!("Made from a finding of {item}:\n\n{text}\n"),
        },
    ];
    for mutation in commands {
        fleet.interview(ACTOR_USER, InterviewCommand::Outline { mutation })?;
    }
    fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::ImprovementLocal(improvement_local::Op::LinkTask {
                task,
                source: item.to_string(),
                finding: text,
                at: chrono::Utc::now().timestamp_millis(),
            }),
        )
        .with_context(|| format!("the task {task} was made, but its link to the finding was not recorded"))?;
    Ok(task)
}

/// The task a lesson captured from `item` is recorded on.
pub fn node_for(conn: &Connection, item: &str) -> Result<Uuid> {
    let nodes = NodeRepo::new(conn);
    let missing = |what: &str| anyhow::anyhow!("{what} has no task to record a lesson on: open one of its tasks and use Improve this there");
    match items::parse(item) {
        Some(Id::Lesson(id)) => Ok(lessons::get(conn, id)?.context("that lesson is gone")?.node_id),
        Some(Id::Change(id)) => Ok(improvement_changes::get(conn, id)?.context("that change is gone")?.draft.run),
        Some(Id::Pattern(id)) => lessons::for_pattern(conn, id)?.last().map(|l| l.node_id).ok_or_else(|| missing("A pattern with no lessons")),
        Some(Id::Analysis(id)) => {
            let found = improvement_local::analysis(conn, &id)?.context("that analysis is gone")?;
            found
                .members
                .iter()
                .filter_map(|m| Uuid::parse_str(m).ok())
                .find(|node| nodes.get(*node).ok().flatten().is_some())
                .ok_or_else(|| missing("This analysis"))
        }
        Some(Id::Metric(_) | Id::Alert(_)) => Err(missing("A metric")),
        None => {
            let node = Uuid::parse_str(item).map_err(|_| missing("An outline"))?;
            if nodes.get(node)?.is_some() { Ok(node) } else { Err(missing("An outline")) }
        }
    }
}

/// Record the user's lesson about `item`, and where it was captured
/// (`surface` `chat` with the session and message, or `item`). Off the UI thread.
pub fn capture(
    fleet: &FleetStore,
    item: &str,
    text: &str,
    origin: improvement_local::Origin,
    at: i64,
) -> Result<Uuid> {
    if text.trim().is_empty() {
        bail!("write what should be different");
    }
    let node = fleet.read(|conn| node_for(conn, item))?;
    let made = fleet.interview(
        ACTOR_USER,
        InterviewCommand::Lessons(lessons::Op::Add { node, text: text.trim().to_string(), category: None, target: String::new() }),
    )?;
    let lesson: Uuid = made
        .get("id")
        .and_then(|id| id.as_str())
        .and_then(|id| Uuid::parse_str(id).ok())
        .context("the lesson was recorded but its id was not returned")?;
    fleet
        .interview(ACTOR_USER, InterviewCommand::ImprovementLocal(improvement_local::Op::RecordOrigin { lesson, origin, at }))
        .with_context(|| format!("the lesson {lesson} was recorded, but where it came from was not"))?;
    Ok(lesson)
}

/// What a commit changed (`git show --stat`), in the node's checkout. Runs
/// git: off the UI thread.
pub fn commit_changes(fleet: &FleetStore, node: Uuid, sha: &str) -> Result<String> {
    if !is_commit_ref(sha) {
        bail!("`{sha}` is not a commit id");
    }
    let dir = tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())?.context(
        "that node's checkout has not been made (or was released), so the commit cannot be shown here; open the node and start its work to make it",
    )?;
    dir.git(&["show", "--stat", "--format=fuller", sha])
        .map_err(|error| anyhow::anyhow!("git show {sha} in {}: {error:#}", dir.path_text()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::outline::{CreatePosition, OutlineMutation};

    fn context() -> Context<'static> {
        Context { now: 10_000_000_000, members_of: &|_| None }
    }

    #[test]
    fn a_lesson_s_evidence_follows_back_to_its_node_and_its_origin() {
        let root = tod_test_util::scratch_dir("tod-detail-lesson");
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        let node = Uuid::new_v4();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        fleet.writer().flush().unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Task one".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        let made = fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::Lessons(lessons::Op::Add { node, text: "the brief was long".into(), category: None, target: String::new() }),
            )
            .unwrap();
        let lesson = fleet.read(|conn| Ok(lessons::get(conn, made["id"].as_str().unwrap().parse()?)?.unwrap())).unwrap();
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::ImprovementLocal(improvement_local::Op::RecordOrigin {
                    lesson: lesson.id,
                    origin: improvement_local::Origin {
                        surface: "chat".into(),
                        key: node.to_string(),
                        session: "s1".into(),
                        turn: Some(4),
                        excerpt: "an agent reply".into(),
                    },
                    at: 1,
                }),
            )
            .unwrap();
        let detail = fleet.read(|conn| of(conn, &items::lesson_id(lesson.id), &context())).unwrap().unwrap();
        let evidence = detail.sections.iter().find(|s| s.heading == "Evidence").unwrap();
        assert!(evidence.lines.iter().any(|l| l.link == Some(Link::Item(node.to_string()))));
        let chat = evidence.lines.iter().find_map(|l| match &l.link {
            Some(Link::Chat { session, turn, .. }) => Some((session.clone(), *turn)),
            _ => None,
        });
        assert_eq!(chat, Some((Some("s1".to_string()), Some(4))));
        assert_eq!(detail.actions, vec![Action::Decline(lesson.id)]);
    }

    #[test]
    fn a_task_made_from_a_finding_is_linked_and_listed_under_it() {
        let root = tod_test_util::scratch_dir("tod-detail-finding-task");
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        let node = Uuid::new_v4();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        fleet.writer().flush().unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Task one".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        let report = analysis::Report {
            findings: vec![
                analysis::Finding { text: "Reviews were sent back twice".into(), examples: Vec::new() },
                analysis::Finding { text: "Briefs ran long".into(), examples: Vec::new() },
            ],
            ..Default::default()
        };
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis {
                    analysis: Analysis {
                        id: "a1".into(),
                        name: "Reviews".into(),
                        parent: None,
                        source: "selection".into(),
                        members: vec![node.to_string()],
                        window_from: None,
                        window_to: 5,
                        definitions: Vec::new(),
                        report: serde_json::to_value(&report).unwrap(),
                        every_hours: None,
                        created_at: 5,
                    },
                }),
            )
            .unwrap();
        let item = items::analysis_id("a1");
        let before = fleet.read(|conn| of(conn, &item, &context())).unwrap().unwrap();
        let offered: Vec<_> = before.actions.iter().filter(|a| matches!(a, Action::TaskFromFinding { .. })).collect();
        assert_eq!(offered.len(), 2, "one task action per finding");
        assert!(create_task(&fleet, &item, None).is_err(), "an analysis needs the finding named");
        assert!(create_task(&fleet, &item, Some(5)).is_err());
        let task = create_task(&fleet, &item, Some(1)).unwrap();
        fleet.reload_if_stale().unwrap();
        let (title, sibling) = fleet
            .read(|conn| {
                let nodes = NodeRepo::new(conn);
                let entry = tod_store::outline::repos::OutlineRepo::new(conn).get_entry(task)?.unwrap();
                Ok((nodes.get(task)?.unwrap().title, entry.list_id == list_id && entry.parent_id.is_none()))
            })
            .unwrap();
        assert_eq!(title, "Improve: Briefs ran long");
        assert!(sibling, "made next to the task the finding is about");
        let after = fleet.read(|conn| of(conn, &item, &context())).unwrap().unwrap();
        let listed = after.sections.iter().find(|s| s.heading == "Tasks made from findings").expect("the tasks section");
        assert_eq!(listed.lines[0].link, Some(Link::Item(task.to_string())));
        let origin = fleet.read(|conn| improvement_local::task_origin(conn, task)).unwrap().unwrap();
        assert_eq!((origin.source.as_str(), origin.finding.as_str()), (item.as_str(), "Briefs ran long"));
    }
}
