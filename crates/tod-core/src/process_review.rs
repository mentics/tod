//! Schedule process reviews from persistent patterns. Each run records the
//! patterns and cases it offered, and leaves their membership intact. Legacy
//! run nodes still resolve the lessons they took in.

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use tod_store::fleet::FleetStore;
use tod_store::interview::InterviewCommand;
use tod_store::lessons::{self, CATEGORY_BRIEF_UNCLEAR, CATEGORY_NECESSARY, Lesson};
use tod_store::outline::repos::{NodeRepo, OutlineRepo};
use tod_store::outline::{Capability, CreatePosition, EXTRA_CONTENT_DETAILS, OutlineMutation};
use tod_store::patterns::{self, Ranked, Selection};
use tod_store::settings::ProcessReviewSettings;
use uuid::Uuid;

const HOUR_MS: i64 = 3_600_000;

/// The actor of everything the app writes for the review.
const MAX_UNSORTED: usize = 20;

/// What a group says when its lessons ask for no change.
const NO_CHANGE: &str = "no change wanted: asking was right (counter-evidence for the others)";

/// Lessons that share a target and a cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub target: String,
    pub category: String,
    pub lessons: Vec<Lesson>,
}

impl Group {
    /// The title the group is shown under.
    pub fn heading(&self) -> &str {
        if self.target.is_empty() {
            NO_CHANGE
        } else {
            &self.target
        }
    }
}

/// `lessons` grouped by (target, cause): the triage brief guidance first
/// (`brief_unclear` is the first target of the review), then the biggest
/// groups.
pub fn groups(lessons: &[Lesson]) -> Vec<Group> {
    let mut by_key: BTreeMap<(String, String), Vec<Lesson>> = BTreeMap::new();
    for lesson in lessons {
        let target = if lesson.category == CATEGORY_NECESSARY {
            String::new()
        } else {
            lesson.target.clone()
        };
        by_key
            .entry((target, lesson.category.clone()))
            .or_default()
            .push(lesson.clone());
    }
    let mut out: Vec<Group> = by_key
        .into_iter()
        .map(|((target, category), lessons)| Group {
            target,
            category,
            lessons,
        })
        .collect();
    out.sort_by(|a, b| {
        let first = |g: &Group| g.category != CATEGORY_BRIEF_UNCLEAR;
        first(a)
            .cmp(&first(b))
            .then(b.lessons.len().cmp(&a.lessons.len()))
            .then(a.target.cmp(&b.target))
    });
    out
}

fn shepherd_target(target: &str) -> bool {
    let target = target.trim().trim_start_matches("./");
    target.starts_with(".claude/agents/shepherd/")
        || target.starts_with(".claude/skills/shepherd-")
        || target.starts_with(".claude/skills/review-shepherd-runs/")
        || target.starts_with(".agents/skills/shepherd-")
        || target.starts_with(".agents/skills/review-shepherd-runs/")
}

fn batch_shepherds(ranked: Vec<(Ranked, bool)>, limit: usize) -> Vec<Ranked> {
    let take_shepherds = ranked.iter().take(limit).any(|(_, shepherd)| *shepherd);
    ranked.into_iter().enumerate().filter_map(|(index, (pattern, shepherd))| {
        (index < limit || take_shepherds && shepherd).then_some(pattern)
    }).collect()
}

/// Select the reviews due at this time, with the most costly patterns first.
pub fn due(
    conn: &rusqlite::Connection,
    settings: &ProcessReviewSettings,
    now: i64,
) -> Result<Option<Selection>> {
    select(conn, settings, now, true)
}

fn select(conn: &rusqlite::Connection, settings: &ProcessReviewSettings, now: i64, scheduled: bool) -> Result<Option<Selection>> {
    if settings.parent.is_none() {
        return Ok(None);
    }
    let ranked = patterns::eligible(conn, now, settings)?.into_iter().map(|ranked| {
        let pattern = patterns::get(conn, ranked.id)?
            .with_context(|| format!("eligible pattern {} disappeared", ranked.id))?;
        Ok((ranked, shepherd_target(&pattern.target)))
    }).collect::<Result<Vec<_>>>()?;
    let ranked = batch_shepherds(ranked, settings.max_patterns);
    let unsorted: Vec<_> = patterns::unassigned(conn)?
        .into_iter()
        .filter(|case| case.status == lessons::STATUS_NEW && case.created_at <= now)
        .filter(|case| {
            case.attribution.origin_phase.is_some()
                || (case.attribution.review_finding_id.is_none()
                    && case.attribution.outside_finding_id.is_none())
        })
        .take(MAX_UNSORTED)
        .collect();
    let earliest = ranked
        .iter()
        .map(|pattern| pattern.earliest)
        .chain(unsorted.iter().map(|case| case.created_at))
        .min();
    let Some(earliest) = earliest else {
        return Ok(None);
    };
    let last = patterns::last_review(conn)?.max(lessons::last_grouped_at(conn)?);
    if scheduled && now.saturating_sub(last.unwrap_or(earliest)) < i64::from(settings.every_hours) * HOUR_MS {
        return Ok(None);
    }
    let unsorted: Vec<_> = unsorted.into_iter().map(|case| case.id).collect();
    let mut lessons = unsorted.clone();
    for pattern in &ranked {
        lessons.extend(
            lessons::for_pattern(conn, pattern.id)?
                .into_iter()
                .map(|case| case.id),
        );
    }
    Ok(Some(Selection {
        ranked,
        unsorted,
        lessons,
    }))
}

fn one_line(text: &str, chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= chars {
        return flat;
    }
    let mut out: String = flat.chars().take(chars).collect();
    out.push_str(" ...");
    out
}

/// The groups as markdown: each lesson with its id, where it came from (the
/// node's slug), what it says and, when the user said something, their words.
fn render_groups(conn: &rusqlite::Connection, groups: &[Group]) -> Result<String> {
    let nodes = NodeRepo::new(conn);
    let mut out = String::new();
    for group in groups {
        let _ = writeln!(
            out,
            "### {} ({}, {} lesson(s))\n",
            group.heading(),
            group.category,
            group.lessons.len()
        );
        for lesson in &group.lessons {
            let slug = nodes
                .get(lesson.node_id)?
                .map(|n| n.slug)
                .unwrap_or_else(|| lesson.node_id.simple().to_string());
            let _ = writeln!(
                out,
                "- lesson `{}` ({}) on node `{slug}`: {}",
                &lesson.id.simple().to_string()[..8],
                lesson.source,
                one_line(&lesson.summary, 400)
            );
            if !lesson.user_quote.trim().is_empty() {
                let _ = writeln!(
                    out,
                    "  - the user said: \"{}\"",
                    one_line(&lesson.user_quote, 400)
                );
            }
        }
        out.push('\n');
    }
    Ok(out)
}

/// What the session is given: the `brief_unclear` lessons with the user's
/// words first (the first target is triage's brief guidance), then every
/// group the run took in.
pub fn render_context(conn: &rusqlite::Connection, run_node: Uuid) -> Result<String> {
    if let Some(review) = tod_store::overlay::review::get(conn, run_node)? {
        return Ok(crate::overlay_follow::render(&review));
    }
    if let Some(selection) = patterns::selection(conn, run_node)? {
        return render_patterns(conn, &selection);
    }
    render_legacy_context(conn, run_node)
}

fn render_legacy_context(conn: &rusqlite::Connection, run_node: Uuid) -> Result<String> {
    let taken = lessons::for_run(conn, run_node)?;
    if taken.is_empty() {
        bail!("no lessons were grouped into node {run_node}: it is not a process-review run");
    }
    let mut out = String::new();
    let unsorted: Vec<_> = taken
        .iter()
        .filter(|case| case.pattern_id.is_none())
        .collect();
    if !unsorted.is_empty() {
        out.push_str("### Sort cases first\n\nUse `tod-cli improve pattern assign` or `new` to file the cases below.\n\n");
        for case in unsorted {
            let _ = writeln!(
                out,
                "- `{}` · {} · {}",
                case.id,
                one_line(&case.target, 160),
                one_line(&case.summary, 240)
            );
        }
        out.push('\n');
    }
    let unclear: Vec<&Lesson> = taken
        .iter()
        .filter(|l| l.category == CATEGORY_BRIEF_UNCLEAR)
        .collect();
    if !unclear.is_empty() {
        out.push_str(
            "### First target: the brief guidance in `surface/triage.md`\n\nThese requests reached the user with a brief that was hard to take in. The user's own words are the evidence: improve the guidance so the next brief is clear.\n\n",
        );
        let nodes = NodeRepo::new(conn);
        for lesson in unclear {
            let slug = nodes
                .get(lesson.node_id)?
                .map(|n| n.slug)
                .unwrap_or_else(|| lesson.node_id.simple().to_string());
            let quote = if lesson.user_quote.trim().is_empty() {
                "(the user gave no words)".to_string()
            } else {
                format!("\"{}\"", one_line(&lesson.user_quote, 600))
            };
            let _ = writeln!(
                out,
                "- lesson `{}` on node `{slug}`: {}\n  - the user said: {quote}",
                &lesson.id.simple().to_string()[..8],
                one_line(&lesson.summary, 400)
            );
        }
        out.push('\n');
    }
    out.push_str("### Every lesson in this run, by target and cause\n\n");
    out.push_str(&render_groups(conn, &groups(&taken))?);
    Ok(out)
}

fn render_case(conn: &rusqlite::Connection, out: &mut String, case: &Lesson) -> Result<()> {
    let slug = NodeRepo::new(conn)
        .get(case.node_id)?
        .map_or_else(|| case.node_id.to_string(), |n| n.slug);
    let _ = writeln!(
        out,
        "- Lesson `{}` on `{slug}` ({}, {}): {}",
        case.id,
        case.source,
        case.status,
        one_line(&case.summary, 400)
    );
    if !case.user_quote.trim().is_empty() {
        let _ = writeln!(
            out,
            "  - The user said: {}",
            one_line(&case.user_quote, 400)
        );
    }
    for evidence in tod_store::efficiency::cases(conn, case.id)? {
        let cost = evidence.cost_tokens.map_or_else(
            || "cost unavailable".into(),
            |tokens| {
                format!(
                    "{tokens} {}tokens",
                    if evidence.estimated { "estimated " } else { "" }
                )
            },
        );
        let _ = writeln!(
            out,
            "  - Task `{}`, session `{}`, turns {}–{}, {cost}",
            evidence.node, evidence.conversation, evidence.first_turn, evidence.last_turn
        );
    }
    Ok(())
}

fn render_ledger(conn: &rusqlite::Connection, out: &mut String, target: &str) -> Result<()> {
    let changes = tod_store::improvement_changes::for_target(conn, target)?;
    if changes.is_empty() {
        return Ok(());
    }
    let _ = writeln!(out, "Earlier changes to `{target}`\n");
    for change in changes {
        render_change(conn, out, &change)?;
    }
    out.push('\n');
    Ok(())
}

fn render_change(
    conn: &rusqlite::Connection,
    out: &mut String,
    change: &tod_store::improvement_changes::Change,
) -> Result<()> {
    let draft = &change.draft;
    let verdict = change.verdict.as_deref().unwrap_or("awaiting verification");
    let _ = writeln!(
        out,
        "- Change `{}` · {} · commit `{}` · {verdict}",
        change.id,
        draft.mechanism.name(),
        draft.commit
    );
    let _ = writeln!(
        out,
        "  - Why this mechanism: {}",
        one_line(&draft.stronger_ruled_out, 400)
    );
    let _ = writeln!(
        out,
        "  - Expected effect: {}",
        one_line(&draft.expects, 400)
    );
    if let Some(record) = tod_store::watch::record_for_change(conn, change.id)? {
        for platform in record.required.iter().chain(record.platforms.keys()).collect::<std::collections::BTreeSet<_>>() {
            if let Some(item) = record.platforms.get(platform) {
                let _ = writeln!(out, "  - {platform}: {} ({} cases over {} nodes before, {} cases over {} nodes after)",
                    item.verdict.as_str(), item.before.cases, item.before.nodes, item.after.cases, item.after.nodes);
            } else {
                let _ = writeln!(out, "  - {platform}: awaiting enough observed nodes");
            }
        }
    }
    for id in &draft.evidence {
        if let Some(case) = lessons::get(conn, *id)? {
            let _ = writeln!(out, "  - Evidence `{id}`: {}", one_line(&case.summary, 400));
        } else {
            let _ = writeln!(out, "  - Evidence `{id}` is unavailable");
        }
    }
    if let (Some(previous), Some(reason)) = (draft.contradicts, &draft.reconciled) {
        let _ = writeln!(
            out,
            "  - Reconciled change `{previous}`: {}",
            one_line(reason, 400)
        );
    }
    Ok(())
}

/// The process-specific checklist and evidence for an otherwise ordinary
/// lifecycle evaluator.
pub fn evaluator_context(conn: &rusqlite::Connection, run: Uuid) -> Result<String> {
    use tod_store::improvement_changes;
    if patterns::selection(conn, run)?.is_none() {
        return Ok(String::new());
    }
    let mut out = String::from(
        "\n\n## Process review checklist\n\n- Confirm each change cites its evidence and any reversal of an earlier change has a reconciliation.\n",
    );
    let changes = improvement_changes::for_run(conn, run)?;
    let targets: std::collections::BTreeSet<_> = changes
        .iter()
        .map(|change| change.draft.target.as_str())
        .collect();
    for target in targets {
        let _ = writeln!(out, "\n### Current changes to `{target}`\n");
        for change in changes
            .iter()
            .filter(|change| change.draft.target == target)
        {
            render_change(conn, &mut out, change)?;
        }
        let earlier = improvement_changes::for_target(conn, target)?;
        if earlier.iter().any(|change| change.draft.run != run) {
            let _ = writeln!(out, "\n### Earlier changes to `{target}`\n");
            for change in earlier.into_iter().filter(|change| change.draft.run != run) {
                render_change(conn, &mut out, &change)?;
            }
        }
    }
    Ok(out)
}

pub fn render_patterns(conn: &rusqlite::Connection, selection: &Selection) -> Result<String> {
    let mut out = String::new();
    let reclaimable = tod_store::improvement_changes::reclaimable(conn)?;
    if !reclaimable.is_empty() {
        out.push_str("### Guidance to consolidate first\n\n");
        for change in reclaimable {
            let _ = writeln!(out, "- Change `{}` at `{}` · {} tokens, {} rules marked reclaimable.",
                change.id, change.draft.target, change.tokens_delta.unwrap_or_default().max(0),
                change.rules_delta.unwrap_or_default().max(0));
        }
        out.push('\n');
    }
    let mut cases = Vec::new();
    for id in &selection.lessons {
        cases.push(
            lessons::get(conn, *id)?
                .with_context(|| format!("process-review case {id} is unavailable"))?,
        );
    }
    let unsorted: Vec<_> = cases
        .iter()
        .filter(|case| selection.unsorted.contains(&case.id))
        .collect();
    if !unsorted.is_empty() {
        out.push_str("### Sort cases first\n\nUse `tod-cli improve pattern assign` or `new` to file the unsorted cases.\n\n");
        for case in unsorted {
            let _ = writeln!(out, "Target: {}", one_line(&case.target, 160));
            render_case(conn, &mut out, case)?;
        }
        out.push('\n');
    }
    out.push_str("### Ranked patterns and their case history\n\n");
    let mut ledger_targets = std::collections::HashSet::new();
    for ranked in &selection.ranked {
        let pattern = patterns::get(conn, ranked.id)?
            .with_context(|| format!("pattern {} is unavailable", ranked.id))?;
        let _ = writeln!(
            out,
            "#### {} · `{}`\n\nTarget `{}`, cause `{}`. Recent evidence: {} tasks, {} cases, {} known tokens, {} known turns.\n",
            pattern.title,
            pattern.id,
            pattern.target,
            pattern.cause,
            ranked.nodes,
            ranked.cases,
            ranked.tokens,
            ranked.turns
        );
        if ledger_targets.insert(pattern.target.clone()) {
            render_ledger(conn, &mut out, &pattern.target)?;
        }
        for case in cases
            .iter()
            .filter(|case| case.pattern_id == Some(pattern.id))
        {
            render_case(conn, &mut out, case)?;
        }
        out.push('\n');
    }
    Ok(out)
}

/// Whether the session for `node` is still to run: lessons were grouped into
/// it and no process-review conversation exists for it yet.
pub fn owed(conn: &rusqlite::Connection, node: Uuid) -> Result<bool> {
    if patterns::selection(conn, node)?.is_none() && lessons::for_run(conn, node)?.is_empty() {
        return Ok(false);
    }
    let started = tod_store::conversation::ConversationRepo::new(conn)
        .latest_for_focus_with_protocol(
            tod_store::conversation::Focus::Node(node),
            tod_store::conversation::ProtocolKind::ProcessReview,
        )?;
    Ok(started.is_none())
}

pub(crate) fn resolve_parent(conn: &rusqlite::Connection, raw: &str) -> Result<Uuid> {
    if let Ok(id) = Uuid::parse_str(raw) {
        return Ok(id);
    }
    NodeRepo::new(conn)
        .get_by_slug(raw)?
        .map(|n| n.id)
        .with_context(|| format!("process_review parent node `{raw}` does not exist"))
}

fn project_target(target: &str) -> bool {
    let target = target.to_ascii_lowercase();
    !shepherd_target(&target) && (target.starts_with("project")
            || target.contains(".agents/skills")
            || target.contains(".claude/skills"))
}

fn for_parent(
    conn: &rusqlite::Connection,
    offered: &Selection,
    project: bool,
    split: bool,
) -> Result<Selection> {
    let mut selection = Selection::default();
    for ranked in &offered.ranked {
        let pattern = patterns::get(conn, ranked.id)?
            .with_context(|| format!("pattern {} is unavailable", ranked.id))?;
        if !split || project_target(&pattern.target) == project {
            selection.ranked.push(ranked.clone());
        }
    }
    for id in &offered.lessons {
        let case = lessons::get(conn, *id)?.with_context(|| format!("case {id} is unavailable"))?;
        if offered.unsorted.contains(id) {
            if !split || project_target(&case.target) == project {
                selection.unsorted.push(*id);
                selection.lessons.push(*id);
            }
        } else if selection
            .ranked
            .iter()
            .any(|ranked| Some(ranked.id) == case.pattern_id)
        {
            selection.lessons.push(*id);
        }
    }
    Ok(selection)
}

/// Make each new review and its selection in one writer transaction. The
/// central store is where the run can read and update cases from other nodes.
pub fn start_run(
    fleet: &FleetStore,
    settings: &ProcessReviewSettings,
    offered: &Selection,
    now: i64,
) -> Result<Vec<Uuid>> {
    start_with_handoff(fleet, settings, offered, now, None)
}

pub(crate) fn start_with_handoff(
    fleet: &FleetStore,
    settings: &ProcessReviewSettings,
    offered: &Selection,
    now: i64,
    handoff: Option<Uuid>,
) -> Result<Vec<Uuid>> {
    start_recorded(fleet, settings, offered, now, handoff, None)
}

pub(crate) fn start_urgent(
    fleet: &FleetStore, settings: &ProcessReviewSettings, offered: &Selection, now: i64, lesson: Uuid,
) -> Result<Vec<Uuid>> {
    start_recorded(fleet, settings, offered, now, None, Some(lesson))
}

fn start_recorded(
    fleet: &FleetStore, settings: &ProcessReviewSettings, offered: &Selection, now: i64,
    handoff: Option<Uuid>, urgent: Option<Uuid>,
) -> Result<Vec<Uuid>> {
    let (made, commands) = fleet.read(|conn| prepare_review(conn, settings, offered, now, handoff, urgent))?;
    if !commands.is_empty() {
        fleet.interview(tod_store::interview::ACTOR_USER, InterviewCommand::Batch { commands })?;
    }
    Ok(made)
}

pub fn prepare_manual_review(
    conn: &rusqlite::Connection, settings: &ProcessReviewSettings, now: i64,
) -> Result<(Vec<Uuid>, Vec<InterviewCommand>)> {
    if settings.parent.is_none() {
        bail!("process_review.parent is not set");
    }
    let Some(selection) = select(conn, settings, now, false)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    prepare_review(conn, settings, &selection, now, None, None)
}

fn prepare_review(
    conn: &rusqlite::Connection, settings: &ProcessReviewSettings, offered: &Selection, now: i64,
    handoff: Option<Uuid>, urgent: Option<Uuid>,
) -> Result<(Vec<Uuid>, Vec<InterviewCommand>)> {
    let parent_raw = settings
        .parent
        .as_deref()
        .context("process_review.parent is not set")?;
    let date = chrono::DateTime::from_timestamp_millis(now)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let mut made = Vec::new();
    let mut commands = Vec::new();
    for (raw, label, project) in [
        (Some(parent_raw), "tod process review", false),
        (
            settings.project_parent.as_deref(),
            "project process review",
            true,
        ),
    ] {
        let Some(raw) = raw else { continue };
        let selection = for_parent(conn, offered, project, settings.project_parent.is_some())?;
        if selection.lessons.is_empty() {
            continue;
        }
        let parent = resolve_parent(conn, raw)?;
        let list_id = OutlineRepo::new(conn).get_entry(parent)?
            .with_context(|| format!("the process_review parent {parent} has no outline entry"))?.list_id;
        let text = render_patterns(conn, &selection)?;
        let files = tod_store::fleet::node_actions::resolve_files_for_node(conn, &parent.to_string())?;
        anyhow::ensure!(!files.is_some_and(|files| files.runs_in_sandbox()),
            "process_review parent {raw} must use local Files to act on cases from other nodes");
        let node = Uuid::new_v4();
        let mutations = [
            OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: Some(parent),
                anchor_id: None,
                position: CreatePosition::Child,
                title: format!("{label} {date}"),
            },
            OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Spec, Capability::Lifecycle],
            },
            OutlineMutation::SetExtraContent {
                node_id: node,
                content_type: EXTRA_CONTENT_DETAILS.to_string(),
                body: text,
            },
        ];
        commands.extend(
            mutations
                .into_iter()
                .map(|mutation| InterviewCommand::Outline { mutation }),
        );
        commands.push(InterviewCommand::RecordPatternReview {
            node,
            selection,
            at: now,
        });
        made.push(node);
    }
    if let Some(run) = handoff {
        commands.push(InterviewCommand::ImprovementRun(tod_store::improvement_runs::Op::Handoff {
            run, nodes: made.clone(), error: None,
        }));
    }
    if let Some(lesson) = urgent {
        if made.is_empty() {
            bail!("the urgent case could not be included in the review");
        }
        commands.push(InterviewCommand::FinishUrgentLesson { lesson });
    }
    Ok((made, commands))
}

/// Join structured cases to patterns on the authoritative store.
pub fn match_patterns(fleet: &FleetStore) -> Result<()> {
    let lessons = fleet.read(tod_store::patterns::ready)?;
    if !lessons.is_empty() {
        fleet.interview(
            tod_store::interview::ACTOR_USER,
            tod_store::interview::InterviewCommand::MatchPatterns { lessons },
        )?;
    }
    Ok(())
}

/// Start the reviews due on the daemon’s current tick.
pub fn start_due(
    fleet: &FleetStore,
    settings: &ProcessReviewSettings,
    now: i64,
) -> Result<Vec<Uuid>> {
    let Some(selection) = fleet.read(|conn| due(conn, settings, now))? else {
        return Ok(Vec::new());
    };
    start_run(fleet, settings, &selection, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting_one_shepherd_pattern_brings_every_eligible_shepherd_pattern() {
        let ranked = |id| Ranked {
            id: Uuid::from_u128(id), nodes: 2, cases: 2, tokens: 1, turns: 1, urgent: false, earliest: 1,
        };
        let patterns = vec![(ranked(1), false), (ranked(2), true), (ranked(3), false), (ranked(4), true)];
        let ids = |limit| batch_shepherds(patterns.clone(), limit)
            .into_iter().map(|pattern| pattern.id.as_u128()).collect::<Vec<_>>();
        assert_eq!(ids(1), [1]);
        assert_eq!(ids(2), [1, 2, 4]);
        assert!(shepherd_target(".claude/agents/shepherd/ui-shepherd.md"));
        assert!(!project_target(".claude/skills/shepherd-common/gap-report.md"));
        assert!(!project_target(".agents/skills/shepherd-common/gap-report.md"));
        assert!(project_target(".agents/skills/deploy/SKILL.md"));
    }

    fn fleet() -> (std::path::PathBuf, FleetStore, Uuid, Uuid) {
        let root = tod_test_util::scratch_dir(format!("tod-process-review-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .enqueue_outline(OutlineMutation::CreateList {
                slug: "t".into(),
                title: "T".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let mut ids = Vec::new();
        for title in ["Process improvements", "Some task"] {
            let id = Uuid::new_v4();
            fleet
                .enqueue_outline(OutlineMutation::CreateNode {
                    node_id: Some(id),
                    list_id,
                    parent_id: None,
                    anchor_id: None,
                    position: CreatePosition::Below,
                    title: title.into(),
                })
                .unwrap();
            ids.push(id);
        }
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        (root, fleet, ids[0], ids[1])
    }

    fn lesson(fleet: &FleetStore, node: Uuid, category: &str, target: &str, quote: &str) -> Uuid {
        let text = if quote.is_empty() {
            format!("a {category} lesson")
        } else {
            quote.to_string()
        };
        let added = fleet
            .interview(
                "user",
                InterviewCommand::Lessons(lessons::Op::Add {
                    node,
                    text,
                    category: Some(category.into()),
                    target: target.into(),
                }),
            )
            .unwrap();
        serde_json::from_value(added["id"].clone()).unwrap()
    }

    fn settings(parent: &str, min: u32) -> ProcessReviewSettings {
        ProcessReviewSettings {
            parent: Some(parent.into()),
            every_hours: 1,
            min_nodes: min,
            ..Default::default()
        }
    }

    #[test]
    fn groups_put_the_triage_brief_first_then_the_biggest() {
        let (root, fleet, _p, task) = fleet();
        lesson(&fleet, task, "app_should_handle", "tod code", "");
        lesson(&fleet, task, "app_should_handle", "tod code", "");
        lesson(
            &fleet,
            task,
            CATEGORY_BRIEF_UNCLEAR,
            "brief",
            "I could not follow it",
        );
        lesson(&fleet, task, CATEGORY_NECESSARY, "ignored", "");
        let all = fleet
            .read(|conn| Ok(lessons::list(conn, None, None)?))
            .unwrap();
        let grouped = groups(&all);
        assert_eq!(grouped[0].category, CATEGORY_BRIEF_UNCLEAR);
        assert_eq!(grouped[1].lessons.len(), 2);
        let necessary = grouped
            .iter()
            .find(|g| g.category == CATEGORY_NECESSARY)
            .unwrap();
        assert!(
            necessary.target.is_empty(),
            "asking was right: no target to change"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn pattern(fleet: &FleetStore, task: Uuid, target: &str) -> (Uuid, Uuid) {
        let lesson = lesson(fleet, task, "app_should_handle", target, "");
        let sorted = fleet
            .interview(
                "user",
                InterviewCommand::SortPattern(patterns::Sort::New {
                    lesson,
                    target: target.into(),
                    cause: "missing rule".into(),
                    title: target.into(),
                }),
            )
            .unwrap();
        (
            lesson,
            serde_json::from_value(sorted["pattern"].clone()).unwrap(),
        )
    }

    #[test]
    fn a_review_needs_a_parent_eligible_patterns_and_enough_time() {
        let (root, fleet, _p, task) = fleet();
        pattern(&fleet, task, "src/rule.rs");
        let now = chrono::Utc::now().timestamp_millis();
        let far = now + 10 * HOUR_MS;
        let due_for = |s: &ProcessReviewSettings, now| {
            fleet.read(|conn| due(conn, s, now)).unwrap().is_some()
        };
        assert!(!due_for(&Default::default(), far));
        assert!(!due_for(&settings("process-improvements", 2), far));
        assert!(!due_for(&settings("process-improvements", 1), now));
        assert!(due_for(&settings("process-improvements", 1), far));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_passed_over_pattern_returns_and_its_cases_stay_attached() {
        let (root, fleet, _parent, task) = fleet();
        let (case_a, a) = pattern(&fleet, task, "src/first.rs");
        let (case_b, b) = pattern(&fleet, task, "src/second.rs");
        let brief = lesson(&fleet, task, CATEGORY_BRIEF_UNCLEAR, "brief", "too long");
        let mut settings = settings("process-improvements", 1);
        settings.max_patterns = 1;
        let far = chrono::Utc::now().timestamp_millis() + 10 * HOUR_MS;
        let run = start_due(&fleet, &settings, far).unwrap()[0];
        let offered = fleet
            .read(|conn| Ok(patterns::selection(conn, run)?.unwrap()))
            .unwrap();
        assert_eq!(offered.ranked.len(), 1);
        assert_eq!(offered.unsorted, [brief]);
        assert!(fleet.read(|conn| owed(conn, run)).unwrap());
        let context = fleet.read(|conn| render_context(conn, run)).unwrap();
        assert!(
            context.contains("Ranked patterns") && context.contains("too long"),
            "{context}"
        );
        assert!(start_due(&fleet, &settings, far).unwrap().is_empty());
        settings.max_patterns = 2;
        let second = start_due(&fleet, &settings, far + HOUR_MS).unwrap()[0];
        let offered = fleet
            .read(|conn| Ok(patterns::selection(conn, second)?.unwrap()))
            .unwrap();
        assert_eq!(offered.ranked.len(), 2);
        assert!(offered.lessons.contains(&case_a) && offered.lessons.contains(&case_b));
        for (id, pattern) in [(case_a, a), (case_b, b)] {
            let case = fleet
                .read(|conn| Ok(lessons::get(conn, id)?.unwrap()))
                .unwrap();
            assert_eq!(case.pattern_id, Some(pattern));
            assert_eq!(case.status, lessons::STATUS_NEW);
            assert!(case.run_node_id.is_none());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_new_review_opens_with_earlier_changes_to_the_same_target() {
        use tod_store::improvement_changes::{self, Mechanism, NewChange};
        let (root, fleet, old_run, task) = fleet();
        let (case, pattern) = pattern(&fleet, task, "src/rule.rs");
        let draft = NewChange {
            run: old_run,
            pattern,
            target: "src/rule.rs".into(),
            evidence: vec![case],
            mechanism: Mechanism::Context,
            stronger_ruled_out: "A check cannot provide this fact".into(),
            expects: "Fewer unnecessary questions".into(),
            contradicts: None,
            reconciled: None,
            commit: "0011223344".repeat(4),
        };
        let conn = tod_store::fleet::schema::open_writer_connection(fleet.paths().db()).unwrap();
        let change = improvement_changes::record(&conn, &draft).unwrap();
        drop(conn);
        let far = chrono::Utc::now().timestamp_millis() + 10 * HOUR_MS;
        let run = start_due(&fleet, &settings("process-improvements", 1), far).unwrap()[0];
        let context = fleet.read(|conn| render_context(conn, run)).unwrap();
        assert!(
            context.contains("Earlier changes to `src/rule.rs`"),
            "{context}"
        );
        assert!(
            context.contains(&change.to_string())
                && context.contains("Fewer unnecessary questions"),
            "{context}"
        );
        assert!(
            context.contains("awaiting verification")
                && context.contains(&format!("Evidence `{case}`")),
            "{context}"
        );
        let ordinary = fleet.read(|conn| evaluator_context(conn, task)).unwrap();
        assert!(ordinary.is_empty());
        let current = NewChange {
            run,
            commit: "4455667788".repeat(4),
            ..draft
        };
        let conn = tod_store::fleet::schema::open_writer_connection(fleet.paths().db()).unwrap();
        improvement_changes::record(&conn, &current).unwrap();
        let evaluation = evaluator_context(&conn, run).unwrap();
        assert!(
            evaluation.contains("reversal of an earlier change has a reconciliation"),
            "{evaluation}"
        );
        assert!(
            evaluation.contains("Current changes") && evaluation.contains("Earlier changes"),
            "{evaluation}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_parent_is_an_error_naming_it_and_takes_nothing() {
        let (root, fleet, _p, task) = fleet();
        lesson(&fleet, task, "app_should_handle", "t", "");
        let far = chrono::Utc::now().timestamp_millis() + 10 * HOUR_MS;
        let err = start_due(&fleet, &settings("no-such-node", 1), far).unwrap_err();
        assert!(format!("{err:#}").contains("no-such-node"), "{err:#}");
        assert_eq!(
            fleet
                .read(|conn| Ok(lessons::list(conn, Some(lessons::STATUS_NEW), None)?))
                .unwrap()
                .len(),
            1
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn project_cases_go_to_a_second_parent_when_one_is_set() {
        let (root, fleet, _p, task) = fleet();
        lesson(&fleet, task, "app_should_handle", "tod code", "");
        lesson(
            &fleet,
            task,
            "asker_could_decide",
            ".claude/skills/deploy/SKILL.md",
            "",
        );
        let mut s = settings("process-improvements", 2);
        s.project_parent = Some("some-task".into());
        let far = chrono::Utc::now().timestamp_millis() + 10 * HOUR_MS;
        let made = start_due(&fleet, &s, far).unwrap();
        assert_eq!(made.len(), 2, "one node under each parent");
        let _ = std::fs::remove_dir_all(root);
    }
}
