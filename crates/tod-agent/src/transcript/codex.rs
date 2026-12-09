//! Codex records user prompts as events and replies as response items.

use std::io::{BufRead, BufReader};
use std::path::Path;

use serde_json::Value;

use super::{Problems, Transcript, TranscriptRead, tool_title};
use crate::usage::TokenUsage;

pub(super) fn read(path: &Path) -> anyhow::Result<TranscriptRead> {
    let file = std::fs::File::open(path)?;
    parse(BufReader::new(file))
}

fn parse(mut reader: impl BufRead) -> anyhow::Result<TranscriptRead> {
    let mut transcript = Transcript::default();
    let mut problems = Problems::default();
    let mut usage = TokenUsage::default();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || !line.ends_with('\n') {
            break;
        }
        let record: Value = match serde_json::from_str(&line) {
            Ok(record) => record,
            Err(_) => {
                problems.note("invalid JSON in a Codex rollout");
                continue;
            }
        };
        let payload = &record["payload"];
        match record["type"].as_str() {
            Some("event_msg") => match payload["type"].as_str() {
                Some("user_message") => {
                    if let Some(text) = payload["message"].as_str() {
                        transcript.push_prompt(text);
                    }
                }
                Some("token_count") => read_usage(&payload["info"], &mut usage),
                _ => {}
            },
            Some("response_item") => read_response(payload, &mut transcript),
            Some("turn_context") => {
                if let Some(model) = payload["model"].as_str() {
                    usage.model = Some(model.into());
                }
            }
            Some("session_meta" | "compacted") => {}
            _ => problems.note("unknown Codex rollout record"),
        }
    }
    transcript.set_usage(usage);
    Ok(TranscriptRead {
        transcript,
        problems: problems.into_vec(),
    })
}

fn read_response(item: &Value, transcript: &mut Transcript) {
    match item["type"].as_str() {
        Some("message") if item["role"] == "assistant" => {
            for block in item["content"].as_array().into_iter().flatten() {
                if let Some(text) = block["text"].as_str() {
                    transcript.push_block(false, text);
                }
            }
        }
        Some("reasoning") => {
            for block in item["summary"].as_array().into_iter().flatten() {
                if let Some(text) = block["text"].as_str() {
                    transcript.push_block(true, text);
                }
            }
        }
        Some("function_call" | "custom_tool_call") => {
            if let (Some(id), Some(name)) = (item["call_id"].as_str(), item["name"].as_str()) {
                let args = item["arguments"]
                    .as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .unwrap_or_default();
                transcript.push_tool(id, &tool_title(name, &args), "pending");
            }
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            if let Some(id) = item["call_id"].as_str() {
                transcript.push_tool(id, "", "completed");
            }
        }
        _ => {}
    }
}

fn read_usage(info: &Value, usage: &mut TokenUsage) {
    let total = &info["total_token_usage"];
    if let Some(input) = total["input_tokens"].as_u64() {
        let cached = total["cached_input_tokens"].as_u64().unwrap_or_default();
        usage.total.input = input.saturating_sub(cached);
        usage.total.cache_read = cached;
        usage.total.output = total["output_tokens"].as_u64().unwrap_or_default();
        usage.total.thinking = total["reasoning_output_tokens"]
            .as_u64()
            .unwrap_or_default();
    }
    if let Some(input) = info["last_token_usage"]["input_tokens"].as_u64() {
        usage.context_tokens = Some(input);
    }
    if let Some(window) = info["model_context_window"].as_u64() {
        usage.context_window = Some(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_public_turns_and_cumulative_usage() {
        let rows = r#"{"type":"session_meta","payload":{}}
{"type":"event_msg","payload":{"type":"user_message","message":"Please inspect it."}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"Please inspect it."}]}}
{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"tool-1","arguments":"{\"command\":\"ls\"}"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"tool-1","output":"a.rs"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Found a.rs."}]}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":50}}}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":20}}}}
{"type":"response_item""#;
        let read = parse(rows.as_bytes()).unwrap();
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
