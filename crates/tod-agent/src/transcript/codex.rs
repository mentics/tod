//! Codex records user prompts as events and replies as response items.

use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::tool_classes;
use super::{
    Problems, Session, SessionEvent, SessionEventKind, SessionRead, ToolCall, ToolResult,
    output_bytes, timestamp, tool_target, tool_title,
};
use crate::usage::{TokenCounts, TokenUsage};

pub(super) fn read(path: &Path) -> anyhow::Result<SessionRead> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    parse(BufReader::new(file)).with_context(|| format!("reading {}", path.display()))
}

fn parse(mut reader: impl BufRead) -> anyhow::Result<SessionRead> {
    let mut log = Log::default();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(record) => log.record(&record),
            Err(_) if !line.ends_with('\n') => break, // May still be written.
            Err(_) => log.problems.note("invalid JSON in a Codex rollout"),
        }
    }
    Ok(log.finish())
}

#[derive(Default)]
struct Log {
    session: Session,
    problems: Problems,
    usage: TokenUsage,
    turn_counts: Option<TokenCounts>,
    usage_time: Option<DateTime<Utc>>,
    structured_usage: bool,
}

impl Log {
    fn push(&mut self, timestamp: Option<DateTime<Utc>>, kind: SessionEventKind) {
        self.session.events.push(SessionEvent { timestamp, kind });
    }

    fn record(&mut self, record: &Value) {
        let time = timestamp(record, &mut self.problems);
        let payload = &record["payload"];
        match record["type"].as_str() {
            Some("session_meta") => {
                self.session.cwd = payload["cwd"].as_str().map(str::to_owned);
                self.session.id = payload["id"]
                    .as_str()
                    .or_else(|| payload["session_id"].as_str())
                    .map(str::to_owned);
            }
            Some("event_msg") => self.event(payload, time),
            Some("response_item") => self.response(payload, time),
            Some("turn_context") => {
                if let Some(model) = payload["model"].as_str() {
                    self.usage.model = Some(model.into());
                }
            }
            Some("token_usage_record") => {
                if let Some(turn) = counts(&payload["turn_token_usage"]) {
                    self.turn_counts = Some(turn);
                    self.usage_time = time;
                    self.structured_usage = true;
                }
                if let Some(total) = counts(&payload["thread_token_usage"]) {
                    self.usage.total = total;
                }
            }
            Some("compacted") => self.push(time, SessionEventKind::Compaction),
            Some("world_state") => {}
            kind => self.unknown("record", kind),
        }
    }

    fn event(&mut self, payload: &Value, time: Option<DateTime<Utc>>) {
        match payload["type"].as_str() {
            Some("user_message") => {
                if let Some(text) = payload["message"].as_str() {
                    self.prompt(time, text.into());
                }
            }
            Some("item_completed") if payload["item"]["type"] == "UserMessage" => {
                self.prompt(time, block_text(&payload["item"]["content"]));
            }
            Some("token_count") => self.legacy_usage(&payload["info"], time),
            Some("task_started" | "task_complete" | "turn_aborted") => self.finish_turn(),
            Some(
                "item_completed"
                | "thread_settings_applied"
                | "agent_message"
                | "agent_reasoning"
                | "agent_reasoning_raw_content"
                | "context_compacted"
                | "exec_command_begin"
                | "exec_command_end"
                | "error"
                | "warning"
                | "patch_apply_begin"
                | "patch_apply_end"
                | "plan_update",
            ) => {}
            kind => self.unknown("event", kind),
        }
    }

    fn prompt(&mut self, time: Option<DateTime<Utc>>, text: String) {
        self.finish_turn();
        if !text.trim().is_empty() {
            self.push(time, SessionEventKind::Prompt(text));
        }
    }

    fn response(&mut self, item: &Value, time: Option<DateTime<Utc>>) {
        match item["type"].as_str() {
            Some("message") if item["role"] == "assistant" => {
                for block in item["content"].as_array().into_iter().flatten() {
                    if let Some(text) = block["text"].as_str() {
                        self.push(time, SessionEventKind::Text(text.into()));
                    }
                }
            }
            Some("reasoning") => {
                self.push(
                    time,
                    SessionEventKind::Thought(block_text(&item["summary"])),
                );
            }
            Some("function_call" | "custom_tool_call") => {
                let (Some(id), Some(name)) = (item["call_id"].as_str(), item["name"].as_str())
                else {
                    self.problems.note("a Codex tool call with no id or name");
                    return;
                };
                let args = match item["arguments"].as_str().map(serde_json::from_str) {
                    Some(Ok(args)) => args,
                    Some(Err(_)) => {
                        self.problems.note("invalid JSON in Codex tool arguments");
                        Value::Null
                    }
                    None => Value::Null,
                };
                let target = tool_target(&args).or_else(|| item["input"].as_str());
                let class =
                    tool_classes::classify(tool_classes::CODEX, name, target, &mut self.problems);
                self.push(
                    time,
                    SessionEventKind::ToolCall(ToolCall {
                        id: id.into(),
                        name: name.into(),
                        class,
                        target: target.map(str::to_owned),
                        title: tool_title(name, &args),
                        subagents: Vec::new(),
                    }),
                );
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                let Some(id) = item["call_id"].as_str() else {
                    self.problems.note("a Codex tool result with no call id");
                    return;
                };
                let output = &item["output"];
                self.push(
                    time,
                    SessionEventKind::ToolResult(ToolResult {
                        call_id: id.into(),
                        ok: output["success"].as_bool(),
                        bytes: output_bytes(output),
                        preview: super::output_preview(output),
                    }),
                );
            }
            Some("message" | "additional_tools" | "configuration_update") => {}
            kind => self.unknown("response item", kind),
        }
    }

    fn unknown(&mut self, record: &str, kind: Option<&str>) {
        let kind = kind.unwrap_or("<missing>");
        self.problems
            .note(format!("unknown Codex {record} type \"{kind}\""));
    }

    fn legacy_usage(&mut self, info: &Value, time: Option<DateTime<Utc>>) {
        if let Some(total) = counts(&info["total_token_usage"]) {
            if !self.structured_usage && total != self.usage.total {
                if let Some(last) = counts(&info["last_token_usage"]) {
                    self.turn_counts
                        .get_or_insert_with(TokenCounts::default)
                        .add(&last);
                    self.usage_time = time;
                }
            }
            self.usage.total = total;
        }
        if let Some(input) = info["last_token_usage"]["input_tokens"].as_u64() {
            self.usage.context_tokens = Some(input);
        }
        if let Some(window) = info["model_context_window"].as_u64() {
            self.usage.context_window = Some(window);
        }
    }

    fn finish_turn(&mut self) {
        if let Some(counts) = self.turn_counts.take() {
            self.push(
                self.usage_time,
                SessionEventKind::Usage {
                    model: self.usage.model.clone(),
                    counts,
                },
            );
        }
        self.structured_usage = false;
    }

    fn finish(mut self) -> SessionRead {
        self.finish_turn();
        if self.session.id.is_none() {
            self.problems.note("a Codex rollout without a session id");
        }
        if !self.usage.is_empty() {
            self.session.usage = Some(self.usage);
        }
        SessionRead {
            session: self.session,
            problems: self.problems.into_vec(),
        }
    }
}

fn block_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn counts(value: &Value) -> Option<TokenCounts> {
    let input = value["input_tokens"].as_u64()?;
    let cache_read = value["cached_input_tokens"].as_u64().unwrap_or_default();
    let cache_write = value["cache_write_input_tokens"]
        .as_u64()
        .unwrap_or_default();
    Some(TokenCounts {
        input: input.saturating_sub(cache_read),
        cache_read,
        cache_write,
        output: value["output_tokens"].as_u64().unwrap_or_default(),
        thinking: value["reasoning_output_tokens"]
            .as_u64()
            .unwrap_or_default(),
        ..TokenCounts::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_redacted_tod_rollouts_without_double_counting_usage() {
        let samples = [
            (include_str!("fixtures/codex-1.jsonl"), 1, 1, 86),
            (include_str!("fixtures/codex-2.jsonl"), 1, 3, 516),
            (include_str!("fixtures/codex-3.jsonl"), 3, 5, 1613),
        ];
        for (index, (fixture, turns, calls, output)) in samples.into_iter().enumerate() {
            let read = parse(fixture.as_bytes()).unwrap();
            assert!(read.problems.is_empty(), "{:?}", read.problems);
            let id = format!("00000000-0000-0000-0000-{:012}", index + 1);
            assert_eq!(read.session.id.as_deref(), Some(id.as_str()));
            let mut prompts = 0;
            let mut tools = 0;
            let mut usage = Vec::new();
            for event in &read.session.events {
                assert!(event.timestamp.is_some());
                match &event.kind {
                    SessionEventKind::Prompt(_) => prompts += 1,
                    SessionEventKind::ToolCall(call) => {
                        tools += 1;
                        let result = read.session.tool_result(&call.id).unwrap();
                        assert!(result.bytes > 0);
                        assert_eq!(result.ok, None);
                    }
                    SessionEventKind::Usage { counts, .. } => usage.push(counts.output),
                    _ => {}
                }
            }
            assert_eq!(prompts, turns);
            assert_eq!(tools, calls);
            assert_eq!(usage.len(), turns);
            assert_eq!(usage.into_iter().sum::<u64>(), output);
            assert_eq!(read.session.usage.unwrap().total.output, output);
        }
    }

    #[test]
    fn reports_unknown_records_and_keeps_reading() {
        let rows = concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"test\"}}\n",
            "{\"type\":\"future_record\",\"payload\":{}}\n",
            "{\"type\":\"compacted\",\"payload\":{}}\n",
        );
        let read = parse(rows.as_bytes()).unwrap();
        assert_eq!(
            read.problems[0].what,
            "unknown Codex record type \"future_record\""
        );
        assert_eq!(read.session.events[0].kind, SessionEventKind::Compaction);
    }

    #[test]
    fn reads_public_turns_and_cumulative_usage() {
        let rows = r#"{"type":"session_meta","payload":{"id":"legacy-id"}}
{"type":"event_msg","payload":{"type":"user_message","message":"Please inspect it."}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"Please inspect it."}]}}
{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"tool-1","arguments":"{\"command\":\"ls\"}"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"tool-1","output":"a.rs"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Found a.rs."}]}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":50}}}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":20}}}}
{"type":"response_item""#;
        let read = parse(rows.as_bytes()).unwrap().into_transcript();
        assert!(read.problems.is_empty());
        assert_eq!(
            read.transcript.to_text(),
            "User:\nPlease inspect it.\n\nAssistant:\nFound a.rs."
        );
        let usage = read.transcript.usage.unwrap();
        assert_eq!(usage.total.input, 40);
        assert_eq!(usage.total.cache_read, 60);
        assert_eq!(usage.total.output, 20);
    }
}
