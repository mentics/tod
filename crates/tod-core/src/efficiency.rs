//! Mechanical measures for a normalized provider transcript.

pub mod daily;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path};

use anyhow::{Context, Result};
use tod_agent::{Session, SessionEventKind as Event, ToolCall, ToolClass};
use tod_store::conversation::ConversationRepo;
use tod_store::efficiency::Lookup;
use tod_store::fleet::{FleetStore, session_files, session_log};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::now_ms;
use tod_store::session_profiles::{self, Observation, Profile};
use uuid::Uuid;

#[derive(Default)]
struct Counters<'a> {
    profile: Profile,
    paths_read: HashSet<&'a str>,
    retryable: HashSet<(ToolClass, &'a str)>,
    first_prompt_ms: Option<i64>,
    last_change_turn: Option<u64>,
}

pub fn profile(session: &Session) -> Profile {
    let mut counters = Counters::default();
    counters.profile.tokens = session.usage.as_ref().map(|usage| usage.total.clone());
    count_events(session, &mut counters, true);
    counters.profile.turns_after_last_change = counters
        .last_change_turn
        .map(|turn| counters.profile.turns.saturating_sub(turn));
    counters.profile
}

fn count_events<'a>(session: &'a Session, counters: &mut Counters<'a>, main: bool) {
    let results: HashMap<_, _> = session
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            Event::ToolResult(value) if !value.call_id.is_empty() => {
                Some((value.call_id.as_str(), value.ok))
            }
            _ => None,
        })
        .collect();
    for event in &session.events {
        let time = event.timestamp.map(|time| time.timestamp_millis());
        match &event.kind {
            Event::Prompt(_) if main => {
                if counters.profile.turns == 0 {
                    counters.first_prompt_ms = time;
                }
                counters.profile.turns += 1;
            }
            Event::ToolCall(call) => {
                let ok = results.get(call.id.as_str()).copied().flatten();
                counters.call(call, ok, time);
                for child in &call.subagents {
                    count_events(child, counters, false);
                }
            }
            _ => {}
        }
    }
    for child in &session.unattached_subagents {
        // Its place in the main turn order is unknown. These calls still
        // contribute counts, but cannot say when the node first changed.
        let mut unplaced = Counters::default();
        count_events(child, &mut unplaced, false);
        counters.profile.calls += unplaced.profile.calls;
        counters.profile.failed_calls += unplaced.profile.failed_calls;
        counters.profile.calls_without_status += unplaced.profile.calls_without_status;
        counters.profile.retried_calls += unplaced.profile.retried_calls;
        counters.profile.repeated_reads += unplaced.profile.repeated_reads;
        counters.profile.help_lookups += unplaced.profile.help_lookups;
        counters.profile.revert_commands += unplaced.profile.revert_commands;
    }
}

impl<'a> Counters<'a> {
    fn call(&mut self, call: &'a ToolCall, ok: Option<bool>, at: Option<i64>) {
        let count = &mut self.profile;
        count.calls += 1;
        let target = call
            .target
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty());
        if let Some(key) = target.map(|target| (call.class, target)) {
            if self.retryable.remove(&key) {
                count.retried_calls += 1;
            }
            if ok == Some(false) {
                self.retryable.insert(key);
            }
        }
        match ok {
            Some(false) => count.failed_calls += 1,
            None => count.calls_without_status += 1,
            Some(true) => {}
        }
        if call.class == ToolClass::Read {
            if let Some(path) = target.and_then(|target| read_path(call, target))
                && !self.paths_read.insert(path)
            {
                count.repeated_reads += 1;
            }
            if self.last_change_turn.is_none() {
                count.reads_before_first_edit += 1;
            }
        }
        if call.class == ToolClass::Search && self.last_change_turn.is_none() {
            count.searches_before_first_edit += 1;
        }
        if target.is_some_and(|command| is_help(call, command)) {
            count.help_lookups += 1;
        }
        let reverts = call.class == ToolClass::Shell && target.is_some_and(is_revert);
        if ok == Some(true) && (call.class == ToolClass::Edit || reverts) {
            if self.last_change_turn.is_none() {
                count.time_to_first_write_ms = self
                    .first_prompt_ms
                    .zip(at)
                    .and_then(|(start, end)| u64::try_from(end - start).ok());
            }
            self.last_change_turn = Some(count.turns);
            if reverts {
                count.revert_commands += 1;
            }
        }
    }
}

fn read_path<'a>(call: &ToolCall, target: &'a str) -> Option<&'a str> {
    if call.name == "WebFetch" || target.starts_with("http://") || target.starts_with("https://") {
        return None;
    }
    if matches!(call.name.as_str(), "Read" | "read_file") {
        return Some(target.trim_start_matches("./"));
    }
    // Shell snippets can read multiple paths. Only recognize a simple one.
    let mut words = target.split_ascii_whitespace();
    let executable = words.next()?;
    let file = words.next()?;
    (matches!(executable, "cat" | "head") && words.next().is_none() && !file.starts_with('-'))
        .then(|| file.trim_start_matches("./"))
}

fn is_help(call: &ToolCall, target: &str) -> bool {
    matches!(call.class, ToolClass::Shell | ToolClass::TodCli)
        && target
            .split_ascii_whitespace()
            .any(|word| word == "--help" || word == "help")
}

fn is_revert(command: &str) -> bool {
    let mut words = command.split_ascii_whitespace();
    words.next() == Some("git")
        && match words.next() {
            Some("restore") => words.any(|word| !word.starts_with('-')),
            Some("revert") => true,
            Some("checkout") => words.any(|word| word == "--"),
            _ => false,
        }
}

/// All addressable lookups in the normalized provider segment.
pub fn lookups(session: &Session) -> Vec<Lookup> {
    let mut found = BTreeMap::new();
    collect_lookups(session, session.cwd.as_deref(), &mut found);
    found
        .into_iter()
        .map(|((kind, key), (calls, estimated_tokens))| Lookup {
            kind: kind.into(),
            key,
            calls,
            estimated_tokens,
        })
        .collect()
}

fn collect_lookups(
    session: &Session,
    parent_cwd: Option<&str>,
    found: &mut BTreeMap<(&'static str, String), (u64, u64)>,
) {
    let cwd = session.cwd.as_deref().or(parent_cwd);
    let results: HashMap<_, _> = session
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            Event::ToolResult(value) => Some((value.call_id.as_str(), value)),
            _ => None,
        })
        .collect();
    for event in &session.events {
        let Event::ToolCall(call) = &event.kind else {
            continue;
        };
        let result = results.get(call.id.as_str());
        if let Some(target) = call.target.as_deref() {
            let estimate = tod_agent::estimate_tokens(target) as u64
                + result.map_or(0, |result| result.bytes as u64 / 4);
            let primary = match call.class {
                ToolClass::Read => read_path(call, target)
                    .and_then(|file| lookup_path(cwd, file))
                    .map(|key| ("file_read", key)),
                ToolClass::Search => search_key(call, target).map(|key| ("search", key)),
                ToolClass::Shell | ToolClass::TodCli if is_help(call, target) => {
                    command_key(target).map(|key| ("help_topic", key))
                }
                _ => None,
            };
            let failure = if result.and_then(|result| result.ok) == Some(false)
                && matches!(call.class, ToolClass::Shell | ToolClass::TodCli)
            {
                command_key(target).map(|key| ("failed_command", key))
            } else {
                None
            };
            for key in primary.into_iter().chain(failure) {
                let (calls, cost) = found.entry(key).or_default();
                *calls += 1;
                *cost = cost.saturating_add(estimate);
            }
        }
        for child in &call.subagents {
            collect_lookups(child, cwd, found);
        }
    }
    for child in &session.unattached_subagents {
        collect_lookups(child, cwd, found);
    }
}

fn lookup_path(cwd: Option<&str>, file: &str) -> Option<String> {
    let file = Path::new(file);
    let path = if file.is_absolute() {
        file.strip_prefix(cwd?).ok()?
    } else {
        file
    };
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    Some(path.to_string_lossy().into_owned())
}

fn search_key(call: &ToolCall, target: &str) -> Option<String> {
    let pattern = if matches!(
        call.name.as_str(),
        "Grep" | "Glob" | "search" | "web_search" | "WebSearch"
    ) {
        target
    } else {
        let mut words = target.split_ascii_whitespace();
        let executable = words.next()?;
        if !matches!(executable, "rg" | "grep") {
            return None;
        }
        words.find(|word| !word.starts_with('-'))?
    };
    let key = pattern
        .trim()
        .trim_matches(['\'', '"'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if key.is_empty() || key.len() > 128 || key.contains("://") || key.contains('=') {
        return None;
    }
    Some(key)
}

fn command_key(target: &str) -> Option<String> {
    let mut words = target.split_ascii_whitespace();
    let executable = Path::new(words.next()?).file_name()?.to_str()?;
    if executable.is_empty()
        || !executable
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    let mut args = words.peekable();
    if executable == "tod-cli" {
        while args.peek().is_some_and(|first| first.starts_with('-')) {
            if args.next() == Some("--data-root") {
                args.next();
            }
        }
    }
    let Some(subcommand) = args.find(|arg| !arg.starts_with('-')) else {
        return Some(executable.into());
    };
    let stable = matches!(
        executable,
        "cargo"
            | "git"
            | "tod-cli"
            | "npm"
            | "pnpm"
            | "yarn"
            | "docker"
            | "uv"
            | "rustup"
            | "kubectl"
            | "just"
            | "make"
    ) && subcommand.len() <= 32
        && subcommand
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-' || b == b'_');
    if stable {
        if executable == "tod-cli" && subcommand == "help" {
            let topic = args.next().filter(|topic| {
                topic.len() <= 32 && topic.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
            });
            return Some(format!(
                "{executable} {subcommand}{}",
                topic.map(|t| format!(" {t}")).unwrap_or_default()
            ));
        }
        return Some(format!("{executable} {subcommand}"));
    }
    Some(executable.into())
}

pub fn common_lookups(
    fleet: &FleetStore,
    since: i64,
    before: i64,
    min_nodes: usize,
) -> Result<Vec<tod_store::efficiency::CommonLookup>> {
    fleet.read(|conn| tod_store::efficiency::common_lookups(conn, since, before, min_nodes))
}

pub fn record_common(
    fleet: &FleetStore,
    settings: &tod_store::settings::EfficiencySettings,
    at: i64,
) -> Result<()> {
    const DAY_MS: i64 = 86_400_000;
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::RecordCommonLookups {
            since: at.saturating_sub(i64::from(settings.lookup_window_days) * DAY_MS),
            before: at.saturating_add(1),
            min_nodes: settings.lookup_min_nodes,
        },
    )?;
    Ok(())
}

/// Observe a session the driver actually ran. Missing and unsupported logs
/// remain visible on the profile row together with reader format problems.
pub fn record_session(fleet: &FleetStore, id: Uuid, ended_at: i64) -> Result<()> {
    let conversation = fleet
        .read(|conn| ConversationRepo::new(conn).get(id))?
        .context("conversation vanished before profiling")?;
    let (observation, session) = observe_session(fleet.paths().root(), &conversation, ended_at, None);
    if let (Some(node), Some(session)) = (conversation.focus.node_id(), session.as_ref()) {
        crate::egregious::lifecycle(fleet, node, id, session)?;
    }
    let has_lookups = !observation.lookups.is_empty() && conversation.focus.node_id().is_some();
    let reason = observation.profile.is_none().then(|| observation.problems.join("; "));
    fleet.interview(ACTOR_USER, InterviewCommand::Batch {
        commands: vec![
            InterviewCommand::SetConversationTranscriptMissing { conversation: id, reason },
            InterviewCommand::RecordSessionProfile { observation },
        ],
    })?;
    if has_lookups {
        let settings =
            tod_store::TodSettings::load(&tod_store::TodPaths::at(fleet.paths().root()))?;
        record_common(fleet, &settings.process_review.efficiency, now_ms())?;
    }
    Ok(())
}

pub(crate) fn observe_session(
    root: &std::path::Path,
    conversation: &tod_store::conversation::Conversation,
    ended_at: i64,
    range: Option<std::ops::Range<i64>>,
) -> (Observation, Option<Session>) {
    let id = conversation.id;
    let mut observation = Observation {
        conversation: id,
        session: conversation.agent_session_id.clone(),
        ended_at,
        profiled_at: now_ms(),
        profile: None,
        problems: Vec::new(),
        lookups: Vec::new(),
    };
    let mut session = None;
    match session_files::locate(root, conversation) {
        Ok(located) => {
            observation
                .problems
                .extend(located.search_problems.iter().cloned());
            match located.read() {
                Ok(mut read) => {
                    if let Some(range) = &range {
                        let full_conversation = range.contains(&conversation.created_at) && range.contains(&conversation.updated_at);
                        let before = read.session.events.len();
                        read.session.events.retain(|event| event.timestamp.map_or(full_conversation,
                            |timestamp| range.contains(&timestamp.timestamp_millis())));
                        if read.session.events.len() != before {
                            observation.problems.push("profile includes only transcript events in the mining range".into());
                        }
                    }
                    observation.profile = Some(profile(&read.session));
                    observation.lookups = lookups(&read.session);
                    session = Some(read.session);
                    observation
                        .problems
                        .extend(read.problems.iter().map(ToString::to_string));
                }
                Err(err) => observation
                    .problems
                    .push(format!("reading the transcript failed: {err:#}")),
            }
        }
        Err(err) => observation
            .problems
            .push(format!("locating the transcript failed: {err:#}")),
    }
    (observation, session)
}

/// Re-profile an observed conversation as the collector supplies its log.
pub fn refresh_collected(fleet: &FleetStore) {
    for (node, session) in session_log::take_collected_sessions(fleet.paths().root()) {
        let result = (|| -> Result<()> {
            let node = Uuid::parse_str(&node)?;
            let sessions = fleet
                .read(|conn| session_profiles::observed_for_node(conn, node, Some(&session)))?;
            for (id, at) in sessions {
                record_session(fleet, id, at)?;
            }
            Ok(())
        })();
        if let Err(err) = result {
            tracing::error!(%node, "profiling the collected transcript failed: {err:#}");
        }
    }
}

pub const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ToRead {
    pub conversation: Uuid,
    pub node: Uuid,
    /// None means it was selected by the ordinary sample.
    pub outlier: Option<&'static str>,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Selection {
    pub candidates: Vec<ToRead>,
    /// Existing profiles with no usable transcript, or no task on which to
    /// file a lesson. Keep the reason for the daily report.
    pub unavailable: Vec<(Uuid, String)>,
}

pub fn to_read(
    fleet: &FleetStore,
    day_start: i64,
    settings: &tod_store::settings::EfficiencySettings,
) -> Result<Selection> {
    let profiles = fleet
        .read(|conn| session_profiles::within(conn, day_start, day_start.saturating_add(DAY_MS)))?;
    Ok(select(profiles, settings))
}

pub(crate) fn select(
    profiles: Vec<session_profiles::WindowProfile>,
    settings: &tod_store::settings::EfficiencySettings,
) -> Selection {
    let mut observations = HashMap::<(&str, &str), Vec<u64>>::new();
    for entry in &profiles {
        if let Some(profile) = &entry.profile {
            for (measure, value) in metrics(profile) {
                observations
                    .entry((&entry.protocol, measure))
                    .or_default()
                    .push(value);
            }
        }
    }
    let medians: HashMap<_, _> = observations
        .into_iter()
        .filter_map(|(key, mut values)| {
            if values.len() < 3 {
                return None;
            }
            values.sort_unstable();
            let hi = values.len() / 2;
            let median = if values.len() % 2 == 0 {
                values[hi - 1] + (values[hi] - values[hi - 1]) / 2
            } else {
                values[hi]
            };
            Some((key, median))
        })
        .collect();

    let mut selection = Selection::default();
    let mut ordinary = Vec::new();
    for entry in &profiles {
        if matches!(entry.protocol.as_str(), "attribution" | "efficiency") {
            continue;
        }
        let (Some(node), Some(profile)) = (entry.node, &entry.profile) else {
            let reason = if entry.node.is_none() {
                "the session has no task for a lesson".into()
            } else if entry.problems.is_empty() {
                "no usable session transcript was recorded".into()
            } else {
                entry.problems.join("; ")
            };
            selection.unavailable.push((entry.conversation, reason));
            continue;
        };
        let outlier = metrics(profile).find_map(|(measure, value)| {
            let median = *medians.get(&(entry.protocol.as_str(), measure))?;
            let percentage = median.saturating_mul(u64::from(settings.outlier_percent)) / 100;
            let minimum = if measure == "time to first write" {
                1_000
            } else {
                1
            };
            (value > median.saturating_add(percentage.max(minimum))).then_some(measure)
        });
        let candidate = ToRead {
            conversation: entry.conversation,
            node,
            outlier,
        };
        if candidate.outlier.is_some() {
            selection.candidates.push(candidate);
        } else if sampled(entry.conversation, settings.sample_percent) {
            ordinary.push(candidate);
        }
    }
    selection.candidates.extend(ordinary);
    selection
}

fn metrics(profile: &Profile) -> impl Iterator<Item = (&'static str, u64)> {
    [
        ("turns", Some(profile.turns)),
        (
            "tokens",
            profile
                .tokens
                .as_ref()
                .map(|tokens| tokens.prompt().saturating_add(tokens.output)),
        ),
        ("calls", Some(profile.calls)),
        ("failed calls", Some(profile.failed_calls)),
        ("retried calls", Some(profile.retried_calls)),
        ("repeated reads", Some(profile.repeated_reads)),
        (
            "searches before first edit",
            Some(profile.searches_before_first_edit),
        ),
        (
            "reads before first edit",
            Some(profile.reads_before_first_edit),
        ),
        ("help lookups", Some(profile.help_lookups)),
        ("time to first write", profile.time_to_first_write_ms),
        ("turns after last change", profile.turns_after_last_change),
        ("revert commands", Some(profile.revert_commands)),
    ]
    .into_iter()
    .filter_map(|(measure, value)| value.map(|value| (measure, value)))
}

fn sampled(conversation: Uuid, percent: u8) -> bool {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(conversation.as_bytes());
    u16::from_be_bytes([hash[0], hash[1]]) % 100 < u16::from(percent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use tod_agent::{SessionEvent, TokenCounts, TokenUsage, ToolResult};

    fn at(ms: i64, kind: Event) -> SessionEvent {
        SessionEvent {
            timestamp: Utc.timestamp_millis_opt(ms).single(),
            kind,
        }
    }

    #[test]
    fn profiles_a_failed_retry_a_repeated_read_and_an_explicit_reversion() {
        let mut events = vec![at(1_000, Event::Prompt("start".into()))];
        let call =
            |events: &mut Vec<SessionEvent>, ms, id: &str, class, name: &str, target: &str, ok| {
                events.push(at(
                    ms,
                    Event::ToolCall(ToolCall {
                        id: id.into(),
                        name: name.into(),
                        class,
                        target: Some(target.into()),
                        title: name.into(),
                        subagents: Vec::new(),
                    }),
                ));
                events.push(at(
                    ms + 1,
                    Event::ToolResult(ToolResult {
                        call_id: id.into(),
                        ok,
                        bytes: 32,
                        preview: None,
                    }),
                ));
            };
        call(
            &mut events,
            1_100,
            "1",
            ToolClass::Shell,
            "Bash",
            "cargo check",
            Some(false),
        );
        call(
            &mut events,
            1_200,
            "2",
            ToolClass::Shell,
            "Bash",
            "cargo check",
            Some(true),
        );
        call(
            &mut events,
            1_300,
            "3",
            ToolClass::Read,
            "Read",
            "./src/lib.rs",
            Some(true),
        );
        call(
            &mut events,
            1_400,
            "4",
            ToolClass::Read,
            "read_file",
            "src/lib.rs",
            Some(true),
        );
        call(
            &mut events,
            1_500,
            "5",
            ToolClass::Search,
            "Grep",
            "find_method",
            Some(true),
        );
        call(
            &mut events,
            1_600,
            "6",
            ToolClass::TodCli,
            "Bash",
            "tod-cli help review",
            Some(true),
        );
        call(
            &mut events,
            1_700,
            "7",
            ToolClass::Edit,
            "Edit",
            "src/lib.rs",
            Some(true),
        );
        events.push(at(2_000, Event::Prompt("undo".into())));
        call(
            &mut events,
            2_100,
            "8",
            ToolClass::Shell,
            "Bash",
            "git restore src/lib.rs",
            Some(true),
        );
        events.push(at(3_000, Event::Prompt("verify".into())));
        call(
            &mut events,
            3_100,
            "9",
            ToolClass::Shell,
            "Bash",
            "cargo check",
            None,
        );
        let usage = TokenCounts {
            input: 100,
            cache_read: 200,
            output: 40,
            ..Default::default()
        };
        let session = Session {
            events,
            usage: Some(TokenUsage {
                total: usage.clone(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            profile(&session),
            Profile {
                turns: 3,
                tokens: Some(usage),
                calls: 9,
                failed_calls: 1,
                calls_without_status: 1,
                retried_calls: 1,
                repeated_reads: 1,
                searches_before_first_edit: 1,
                reads_before_first_edit: 2,
                help_lookups: 1,
                time_to_first_write_ms: Some(700),
                turns_after_last_change: Some(1),
                revert_commands: 1,
            }
        );
    }

    #[test]
    fn normalizes_a_worktree_read_and_keeps_a_failed_command_signature() {
        let event = |name: &str, target: &str, class| {
            at(
                10,
                Event::ToolCall(ToolCall {
                    id: name.into(),
                    name: name.into(),
                    class,
                    target: Some(target.into()),
                    title: name.into(),
                    subagents: Vec::new(),
                }),
            )
        };
        let session = Session {
            cwd: Some("/tmp/worktree".into()),
            events: vec![
                event("Read", "/tmp/worktree/src/lib.rs", ToolClass::Read),
                event("Grep", "fixture_name", ToolClass::Search),
                event("Bash", "cargo test --package crate", ToolClass::Shell),
                at(
                    20,
                    Event::ToolResult(ToolResult {
                        call_id: "Bash".into(),
                        ok: Some(false),
                        bytes: 40,
                        preview: None,
                    }),
                ),
            ],
            ..Default::default()
        };
        let lookups = lookups(&session);
        assert!(
            lookups
                .iter()
                .any(|lookup| lookup.kind == "file_read" && lookup.key == "src/lib.rs")
        );
        assert!(
            lookups
                .iter()
                .any(|lookup| lookup.kind == "search" && lookup.key == "fixture_name")
        );
        assert!(lookups.iter().any(|lookup| lookup.kind == "failed_command"
            && lookup.key == "cargo test"
            && lookup.estimated_tokens > 0));
    }

    #[test]
    fn outliers_use_their_own_protocol_and_the_ordinary_sample_is_stable() {
        use tod_store::settings::EfficiencySettings;
        let review = [10, 11, 12, 45, 12];
        let implementation = [40, 45, 51, 57, 62];
        let id = |ix| Uuid::from_u128(ix as u128);
        let entries = || {
            review
                .into_iter()
                .enumerate()
                .map(|(ix, turns)| (ix + 1, "review", turns))
                .chain(
                    implementation
                        .into_iter()
                        .enumerate()
                        .map(|(ix, turns)| (ix + 6, "implementation", turns)),
                )
                .chain([(11, "attribution", 200), (12, "efficiency", 200)])
                .map(|(ix, protocol, turns)| session_profiles::WindowProfile {
                    conversation: id(ix),
                    node: Some(id(ix + 100)),
                    protocol: protocol.into(),
                    profile: Some(Profile {
                        turns,
                        ..Default::default()
                    }),
                    problems: Vec::new(),
                })
                .collect::<Vec<_>>()
        };
        let outliers = select(
            entries(),
            &EfficiencySettings {
                sample_percent: 0,
                ..Default::default()
            },
        );
        assert_eq!(
            outliers.candidates,
            [ToRead {
                conversation: id(4),
                node: id(104),
                outlier: Some("turns")
            }]
        );
        let settings = EfficiencySettings {
            sample_percent: 40,
            ..Default::default()
        };
        let a = select(entries(), &settings);
        let b = select(entries(), &settings);
        assert_eq!(a.candidates, b.candidates);
        let all = select(
            entries(),
            &EfficiencySettings {
                sample_percent: 100,
                ..Default::default()
            },
        );
        assert_eq!(all.candidates.len(), 10);
        assert_eq!(all.candidates[0].conversation, id(4));
    }

    #[test]
    fn a_missing_transcript_still_records_the_observation() {
        let fx = crate::interview::test_support::fixture();
        let conversation = Uuid::new_v4();
        fx.fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::CreateConversation {
                    id: conversation,
                    focus: tod_store::conversation::Focus::Node(fx.node),
                    protocol: tod_store::conversation::ProtocolKind::Review,
                    platform: Some("claude".into()),
                    model: None,
                    effort: None,
                },
            )
            .unwrap();
        record_session(&fx.fleet, conversation, 200).unwrap();
        fx.fleet
            .read(|conn| {
                let saved = session_profiles::get(conn, conversation)?.unwrap();
                assert_eq!(saved.ended_at, 200);
                assert!(saved.profile.is_none());
                assert!(saved.problems[0].contains("no agent session ID"));
                let missing: Option<String> = conn.query_row(
                    "SELECT transcript_missing FROM conversations WHERE id = ?1",
                    [tod_store::outline::uuid_to_blob(conversation)], |row| row.get(0),
                )?;
                assert!(missing.unwrap().contains("no agent session ID"));
                Ok(())
            })
            .unwrap();

        let session = Uuid::new_v4().to_string();
        fx.fleet.interview(ACTOR_USER, InterviewCommand::SetConversationSession {
            conversation_id: conversation, agent_session_id: Some(session.clone()),
            session_name: None, launch: None,
        }).unwrap();
        let mirror = session_log::local_dir(fx.fleet.paths().root(), &fx.node.to_string());
        std::fs::create_dir_all(&mirror).unwrap();
        std::fs::write(mirror.join(format!("-fixture__{session}.jsonl")),
            b"{\"type\":\"user\",\"message\":{\"content\":\"Review the change\"}}\n").unwrap();
        record_session(&fx.fleet, conversation, 300).unwrap();
        fx.fleet.read(|conn| {
            let missing: Option<String> = conn.query_row(
                "SELECT transcript_missing FROM conversations WHERE id = ?1",
                [tod_store::outline::uuid_to_blob(conversation)], |row| row.get(0),
            )?;
            assert!(missing.is_none());
            Ok(())
        }).unwrap();
    }
}
