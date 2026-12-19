//! Lessons, patterns, changes, analyses, metrics and metric alerts as
//! collection items (`doc/redesign/self-improvement.md`), so the same chips
//! find, filter and group them as any other item. "New lessons" or "Applied
//! changes" are saved collections over these items, never code.
//!
//! Item ids carry their kind (`lesson:<uuid>`); [`parse`] reads one back.

use std::{collections::BTreeSet, sync::Arc};

use anyhow::Result;
use rusqlite::Connection;
use tod_store::{
    improvement_changes, improvement_local,
    lessons::{self, Lesson},
    patterns,
    watch::Verdict,
};
use uuid::Uuid;

use super::metrics;
use crate::collection::{Config, Item};

pub const KIND_LESSON: &str = "Lesson";
pub const KIND_PATTERN: &str = "Pattern";
pub const KIND_CHANGE: &str = "Change";
pub const KIND_ANALYSIS: &str = "Analysis";
pub const KIND_METRIC: &str = "Metric";
pub const KIND_ALERT: &str = "Alert";

/// Every kind this module makes, for what asks "is this an improvement item".
pub const KINDS: [&str; 6] = [KIND_LESSON, KIND_PATTERN, KIND_CHANGE, KIND_ANALYSIS, KIND_METRIC, KIND_ALERT];

/// What an item id names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Id {
    Lesson(Uuid),
    Pattern(Uuid),
    Change(Uuid),
    Analysis(String),
    Metric(String),
    /// The alert of the metric with this id.
    Alert(String),
}

pub fn lesson_id(id: Uuid) -> String {
    format!("lesson:{id}")
}
pub fn pattern_id(id: Uuid) -> String {
    format!("pattern:{id}")
}
pub fn change_id(id: Uuid) -> String {
    format!("change:{id}")
}
pub fn analysis_id(id: &str) -> String {
    format!("analysis:{id}")
}
pub fn metric_id(id: &str) -> String {
    format!("metric:{id}")
}
pub fn alert_id(metric: &str) -> String {
    format!("alert:{metric}")
}

/// Which improvement item `id` is, if it is one.
pub fn parse(id: &str) -> Option<Id> {
    let (kind, rest) = id.split_once(':')?;
    let uuid = || Uuid::parse_str(rest).ok();
    match kind {
        "lesson" => uuid().map(Id::Lesson),
        "pattern" => uuid().map(Id::Pattern),
        "change" => uuid().map(Id::Change),
        "analysis" => Some(Id::Analysis(rest.to_string())),
        "metric" => Some(Id::Metric(rest.to_string())),
        "alert" => Some(Id::Alert(rest.to_string())),
        _ => None,
    }
}

/// Whether an item of `kind` is one of these.
pub fn is_improvement_kind(kind: &str) -> bool {
    KINDS.contains(&kind)
}

fn lesson_status(status: &str) -> &'static str {
    match status {
        lessons::STATUS_NEW => "New",
        lessons::STATUS_GROUPED => "Grouped",
        lessons::STATUS_APPLIED => "Applied",
        lessons::STATUS_DECLINED => "Declined",
        _ => "New",
    }
}

fn pattern_status(status: &str) -> &'static str {
    match status {
        patterns::OPEN => "Open",
        patterns::ADDRESSED => "Addressed",
        patterns::RESOLVED => "Resolved",
        patterns::DECLINED => "Declined",
        _ => "Open",
    }
}

fn verdict_status(verdict: Option<&str>) -> &'static str {
    match verdict {
        Some(v) if v == Verdict::Confirmed.as_str() => "Confirmed",
        Some(v) if v == Verdict::NoEffect.as_str() => "No effect",
        Some(v) if v == Verdict::Regressed.as_str() => "Regressed",
        _ => "Watching",
    }
}

fn shorten(text: &str, longest: usize) -> String {
    let first = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    if first.chars().count() <= longest {
        return first.to_string();
    }
    let mut out: String = first.chars().take(longest.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn tags(values: impl IntoIterator<Item = String>) -> Arc<[String]> {
    let mut seen = BTreeSet::new();
    values.into_iter().filter(|value| !value.trim().is_empty() && seen.insert(value.clone())).collect::<Vec<_>>().into()
}

fn item(id: String, name: String, kind: &'static str, status: &'static str, parent: Option<String>, detail: String) -> Item {
    Item {
        id: id.into(),
        name: name.into(),
        kind,
        status,
        phase: "".into(),
        tags: Arc::from([]),
        cost: None,
        unpriced: 0,
        session: None,
        at: 0,
        parent: parent.map(Into::into),
        detail: (!detail.is_empty()).then(|| detail.into()),
    }
}

fn lesson_item(lesson: &Lesson, pattern_ids: &BTreeSet<Uuid>) -> Item {
    let mut detail = lesson.summary.trim().to_string();
    if !lesson.user_quote.trim().is_empty() && lesson.user_quote.trim() != lesson.summary.trim() {
        detail.push_str(&format!("\n\nThe user said: {}", lesson.user_quote.trim()));
    }
    let mut made = item(
        lesson_id(lesson.id),
        shorten(&lesson.summary, 120),
        KIND_LESSON,
        lesson_status(&lesson.status),
        lesson.pattern_id.filter(|id| pattern_ids.contains(id)).map(pattern_id),
        detail,
    );
    made.phase = lesson.attribution.origin_phase.clone().unwrap_or_default().into();
    made.tags = tags([lesson.source.clone(), lesson.category.clone(), lesson.target.clone()]);
    made
}

/// The improvement items of a data root. `base` is the data root's own items
/// (an alert measures the tasks a saved collection selects among them);
/// `collection` finds a saved collection by id. Reads only.
pub fn of(conn: &Connection, base: &[Item], collection: &dyn Fn(&str) -> Option<Config>, now: i64) -> Result<Vec<Item>> {
    let mut out = Vec::new();
    let all_patterns = patterns::list(conn, None, None)?;
    let pattern_ids: BTreeSet<Uuid> = all_patterns.iter().map(|p| p.id).collect();
    for pattern in &all_patterns {
        let mut made = item(
            pattern_id(pattern.id),
            pattern.title.clone(),
            KIND_PATTERN,
            pattern_status(&pattern.status),
            None,
            format!("Target: {}\nCause: {}", pattern.target, pattern.cause),
        );
        made.tags = tags(
            std::iter::once(pattern.target.clone()).chain(std::iter::once(pattern.cause.clone())).chain(pattern.platforms.iter().cloned()),
        );
        out.push(made);
    }
    for lesson in lessons::list(conn, None, None)?.iter().rev() {
        out.push(lesson_item(lesson, &pattern_ids));
    }
    for change in improvement_changes::recent(conn, None, 1000)? {
        let mut made = item(
            change_id(change.id),
            format!("{}: {}", change.draft.mechanism.name(), shorten(&change.draft.expects, 100)),
            KIND_CHANGE,
            verdict_status(change.verdict.as_deref()),
            pattern_ids.contains(&change.draft.pattern).then(|| pattern_id(change.draft.pattern)),
            format!("Target: {}\nCommit: {}\nExpects: {}", change.draft.target, change.draft.commit, change.draft.expects),
        );
        made.tags = tags([change.draft.mechanism.name().to_string(), change.draft.target.clone()]);
        out.push(made);
    }
    let analyses = improvement_local::analyses(conn)?;
    let analysis_ids: BTreeSet<&str> = analyses.iter().map(|a| a.id.as_str()).collect();
    let failures = improvement_local::repeat_failures(conn)?;
    for analysis in &analyses {
        let mut made = item(
            analysis_id(&analysis.id),
            analysis.name.clone(),
            KIND_ANALYSIS,
            if failures.contains_key(&analysis.id) { "Failed" } else { "Done" },
            analysis.parent.as_deref().filter(|p| analysis_ids.contains(p)).map(analysis_id),
            match failures.get(&analysis.id) {
                Some((error, at)) => format!("The repeat at {} failed: {error}", super::detail::when(*at)),
                None => format!("{} items, up to {}", analysis.members.len(), super::detail::when(analysis.window_to)),
            },
        );
        made.tags = tags([analysis.source.clone()]);
        out.push(made);
    }
    for metric in improvement_local::metrics(conn)? {
        let evaluated = collection(&metric.view_id)
            .map(|config| metrics::evaluate(conn, &metric, &metrics::members(base, &config), now))
            .transpose()?;
        let breached = evaluated.as_ref().is_some_and(|e| e.breached);
        let mut made = item(
            metric_id(&metric.id),
            metric.name.clone(),
            KIND_METRIC,
            if breached { "Alert" } else { "Watching" },
            None,
            metrics::summary(&metric, evaluated.as_ref()),
        );
        made.tags = tags([metric.measure.clone()]);
        out.push(made);
        if breached && let Some(evaluated) = evaluated {
            let mut alert = item(
                alert_id(&metric.id),
                format!("{} is {} its threshold", metric.name, metric.direction),
                KIND_ALERT,
                "Alert",
                Some(metric_id(&metric.id)),
                metrics::summary(&metric, Some(&evaluated)),
            );
            alert.tags = tags([metric.measure.clone()]);
            out.push(alert);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_name_their_kind_and_read_back() {
        let id = Uuid::new_v4();
        assert_eq!(parse(&lesson_id(id)), Some(Id::Lesson(id)));
        assert_eq!(parse(&pattern_id(id)), Some(Id::Pattern(id)));
        assert_eq!(parse(&change_id(id)), Some(Id::Change(id)));
        assert_eq!(parse(&analysis_id("a-1")), Some(Id::Analysis("a-1".into())));
        assert_eq!(parse(&metric_id("m")), Some(Id::Metric("m".into())));
        assert_eq!(parse(&alert_id("m")), Some(Id::Alert("m".into())));
        assert_eq!(parse("lesson:not-a-uuid"), None);
        assert_eq!(parse(&id.to_string()), None);
    }

    #[test]
    fn names_are_one_short_line() {
        assert_eq!(shorten("first\nsecond", 10), "first");
        assert_eq!(shorten("abcdefghij", 5), "abcd…");
        assert_eq!(shorten("\n  \nreal", 10), "real");
    }
}
