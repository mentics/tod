//! Mechanical measures for a normalized provider transcript.
use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use tod_agent::{Session, SessionEventKind as Event, ToolCall, ToolClass};
use tod_store::conversation::ConversationRepo;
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

/// Observe a session the driver actually ran. Missing and unsupported logs
/// remain visible on the profile row together with reader format problems.
pub fn record_session(fleet: &FleetStore, id: Uuid, ended_at: i64) -> Result<()> {
    let conversation = fleet
        .read(|conn| ConversationRepo::new(conn).get(id))?
        .context("conversation vanished before profiling")?;
    let mut observation = Observation {
        conversation: id,
        session: conversation.agent_session_id.clone(),
        ended_at,
        profiled_at: now_ms(),
        profile: None,
        problems: Vec::new(),
    };
    match session_files::locate(fleet.paths().root(), &conversation) {
        Ok(located) => {
            observation
                .problems
                .extend(located.search_problems.iter().cloned());
            match located.read() {
                Ok(read) => {
                    observation.profile = Some(profile(&read.session));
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
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::RecordSessionProfile { observation },
    )?;
    Ok(())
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
                Ok(())
            })
            .unwrap();
    }
}
