//! Claude Code's session log: `<config>/projects/<project>/<session-id>.jsonl`,
//! one record per line. Prompts, replies and tool results are `user` and
//! `assistant` records carrying an API message; everything else (titles,
//! file snapshots, attachments, modes) is bookkeeping. Subagent logs are
//! nested under the calls that started them.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::Path;

use chrono::{DateTime, Utc};

use anyhow::Context;
use serde_json::Value;

use super::tool_classes;
use super::{
    Problems, Session, SessionEvent, SessionEventKind, SessionRead, ToolCall, ToolResult,
    TranscriptRead, a, timestamp, tool_target, tool_title,
};
use crate::run_state::find_claude_session_log;
use crate::usage::{
    ClaudeCostState, TokenCounts, TokenUsage, anthropic_counts, apply_cost_states,
    claude_cost_state,
};

/// Record types that carry no part of the conversation.
const BOOKKEEPING: &[&str] = &[
    "agent-name",
    "api-request",
    "api-request-blob",
    "api-request-route",
    "api-request-shape",
    "ai-title",
    "atis-latch",
    "attachment",
    "bridge-session",
    "cost-state",
    "custom-title",
    "file-history-delta",
    "file-history-snapshot",
    "isolation-latch",
    "last-prompt",
    "mode",
    "permission-mode",
    "pr-link",
    "progress",
    "queue-operation",
    "session-owner",
    "summary",
    "system",
    "tools-used",
];

pub(super) fn read(config_dir: &Path, session_id: &str) -> anyhow::Result<Option<TranscriptRead>> {
    let Some(path) = find_claude_session_log(config_dir, session_id) else {
        return Ok(None);
    };
    Ok(Some(read_session(&path, session_id)?.into_transcript()))
}

pub(super) fn read_session(path: &Path, session_id: &str) -> anyhow::Result<SessionRead> {
    let mut log = Log::new(Some(session_id));
    let mut problems = Problems::default();
    let mut inline = BTreeMap::new();
    for_each_record(path, &mut problems, |record, problems| {
        if record["isSidechain"] == true {
            log.tally.note(record, true);
            let id = record["agentId"].as_str();
            inline
                .entry(id.map(str::to_owned))
                .or_insert_with(|| Log::new(id))
                .note(record, true, problems);
        } else {
            log.note(record, false, problems);
        }
    })?;
    let subagents = path.with_extension("").join("subagents");
    let entries = match std::fs::read_dir(&subagents) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("listing {}", subagents.display()));
        }
    };
    for entry in entries.into_iter().flatten() {
        let path = entry
            .with_context(|| format!("listing {}", subagents.display()))?
            .path();
        let Some(agent_id) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("agent-"))
            .filter(|_| path.extension().is_some_and(|ext| ext == "jsonl"))
        else {
            continue;
        };
        // The standalone log supersedes the inline copy of this sidechain.
        inline.remove(&Some(agent_id.into()));
        let mut child = Log::new(Some(agent_id));
        for_each_record(&path, &mut problems, |record, problems| {
            log.tally.note(record, true);
            child.note(record, true, problems);
        })?;
        log.attach(Some(agent_id), child.finish(), &mut problems);
    }
    for (id, child) in inline {
        log.attach(id.as_deref(), child.finish(), &mut problems);
    }
    for _ in &log.subagent_calls {
        problems.note("a Claude subagent call with no readable log");
    }
    Ok(SessionRead {
        session: log.finish(),
        problems: problems.into_vec(),
    })
}

struct Log {
    session: Session,
    tally: Tally,
    usage_events: HashMap<String, usize>,
    subagent_calls: HashMap<String, String>,
}

impl Log {
    fn new(id: Option<&str>) -> Self {
        Self {
            session: Session {
                id: id.map(str::to_owned),
                ..Session::default()
            },
            tally: Tally::default(),
            usage_events: HashMap::new(),
            subagent_calls: HashMap::new(),
        }
    }

    fn note(&mut self, record: &Value, subagent_log: bool, problems: &mut Problems) {
        if self.session.cwd.is_none() {
            self.session.cwd = record["cwd"].as_str().map(str::to_owned);
        }
        let response = self.tally.note(record, subagent_log);
        let time = timestamp(record, problems);
        push_record(
            &mut self.session,
            &mut self.subagent_calls,
            time,
            record,
            problems,
        );
        if let Some(response) = response {
            let (id, model, counts, _) = &self.tally.responses[response];
            let index = *self
                .usage_events
                .entry(id.clone())
                .or_insert(self.session.events.len());
            let kind = SessionEventKind::Usage {
                model: Some(model.clone()),
                counts: counts.clone(),
            };
            if index == self.session.events.len() {
                self.session.events.push(SessionEvent {
                    timestamp: time,
                    kind,
                });
            } else {
                self.session.events[index].kind = kind;
            }
        }
    }

    fn attach(&mut self, agent_id: Option<&str>, child: Session, problems: &mut Problems) {
        let call = agent_id
            .and_then(|id| self.subagent_calls.remove(id))
            .and_then(|id| {
                self.session
                    .events
                    .iter_mut()
                    .find_map(|event| match &mut event.kind {
                        SessionEventKind::ToolCall(call) if call.id == id => Some(call),
                        _ => None,
                    })
            });
        if let Some(call) = call {
            call.subagents.push(child);
        } else {
            problems.note("a Claude subagent log with no launching call");
            self.session.unattached_subagents.push(child);
        }
    }

    fn finish(mut self) -> Session {
        let usage = self.tally.into_usage();
        self.session.usage = (!usage.is_empty()).then_some(usage);
        self.session
    }
}

/// Identify older shepherd runs the same way the standalone report did,
/// from the opening records. Registered sessions can supply an exact label.
pub fn has_shepherd_manager_marker(path: &Path) -> anyhow::Result<bool> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    for (index, line) in BufReader::new(file).lines().take(14).enumerate() {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        if line.contains("shepherd-manager")
            && (index < 4
                || line.contains("command-name")
                || line.contains("\"name\":\"Skill\"")
                || line.contains("shepherd-manager skill"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Default)]
pub struct ClaudeSubagentMetadata {
    pub kind: Option<String>,
    pub description: Option<String>,
}

pub fn subagent_metadata(parent: &Path, child_id: &str) -> anyhow::Result<ClaudeSubagentMetadata> {
    anyhow::ensure!(
        !child_id.is_empty()
            && child_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
        "invalid Claude subagent ID {child_id:?}"
    );
    let path = parent
        .with_extension("")
        .join("subagents")
        .join(format!("agent-{child_id}.meta.json"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ClaudeSubagentMetadata::default());
        }
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let data: Value =
        serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
    Ok(ClaudeSubagentMetadata {
        kind: data["agentType"]
            .as_str()
            .or_else(|| data["subagent_type"].as_str())
            .map(str::to_owned),
        description: data["description"].as_str().map(str::to_owned),
    })
}

/// Call `each` with every record in the log at `path`.
fn for_each_record(
    path: &Path,
    problems: &mut Problems,
    mut each: impl FnMut(&Value, &mut Problems),
) -> anyhow::Result<()> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .with_context(|| format!("reading {}", path.display()))?;
        if read == 0 {
            break;
        }
        let complete = line.ends_with(b"\n");
        let text = String::from_utf8_lossy(&line);
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(record) => each(&record, problems),
            // A last line without its newline is still being written.
            Err(_) if !complete => {}
            Err(_) => problems.note("a line that is not JSON"),
        }
    }
    Ok(())
}

/// The usage a log's records carry. Claude Code writes an API response as
/// a record per content block, each carrying the response's usage, so a
/// response is counted once, by its message id, as its latest record says.
#[derive(Default)]
struct Tally {
    /// Message id → (model, counts, from a subagent), in first-seen order.
    responses: Vec<(String, String, TokenCounts, bool)>,
    index: HashMap<String, usize>,
    /// The latest main-chain response's whole prompt.
    context_tokens: Option<u64>,
    /// The model that served the latest main-chain response.
    model: Option<String>,
    cost_states: Vec<ClaudeCostState>,
}

impl Tally {
    fn note(&mut self, record: &Value, subagent_log: bool) -> Option<usize> {
        match record.get("type").and_then(Value::as_str) {
            Some("assistant") => {}
            Some("cost-state") if !subagent_log => {
                self.cost_states.push(claude_cost_state(record));
                return None;
            }
            _ => return None,
        }
        let (Some(usage), Some(id)) = (
            record.pointer("/message/usage"),
            record.pointer("/message/id").and_then(Value::as_str),
        ) else {
            return None;
        };
        let model = record
            .pointer("/message/model")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        // Claude Code's own stand-in replies (an API error, an interrupt)
        // never reached a model.
        if model == "<synthetic>" {
            return None;
        }
        let sidechain = subagent_log
            || record
                .get("isSidechain")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let counts = anthropic_counts(usage);
        if !sidechain {
            self.context_tokens = Some(counts.prompt());
            self.model = Some(model.to_string());
        }
        let response = (id.to_string(), model.to_string(), counts, sidechain);
        match self.index.get(id) {
            Some(&at) => {
                self.responses[at] = response;
                Some(at)
            }
            None => {
                let index = self.responses.len();
                self.index.insert(id.to_string(), index);
                self.responses.push(response);
                Some(index)
            }
        }
    }

    fn into_usage(self) -> TokenUsage {
        let mut usage = TokenUsage {
            context_tokens: self.context_tokens,
            model: self.model,
            ..TokenUsage::default()
        };
        for (_, model, counts, sidechain) in &self.responses {
            usage.total.add(counts);
            usage.by_model.entry(model.clone()).or_default().add(counts);
            if *sidechain {
                usage.subagents.add(counts);
            }
        }
        apply_cost_states(&mut usage, self.cost_states);
        usage
    }
}

fn push_record(
    session: &mut Session,
    subagent_calls: &mut HashMap<String, String>,
    time: Option<DateTime<Utc>>,
    record: &Value,
    problems: &mut Problems,
) {
    let mut push = |kind| {
        session.events.push(SessionEvent {
            timestamp: time,
            kind,
        })
    };
    let flag = |key: &str| record.get(key).and_then(Value::as_bool).unwrap_or(false);
    let Some(kind) = record.get("type").and_then(Value::as_str) else {
        problems.note("a record with no type");
        return;
    };
    if kind == "system" && record["subtype"] == "compact_boundary" {
        push(SessionEventKind::Compaction);
        return;
    }
    if kind != "user" && kind != "assistant" {
        if !BOOKKEEPING.contains(&kind) {
            problems.note(format!("an unknown record type \"{kind}\""));
        }
        return;
    }
    if flag("isMeta") || flag("isCompactSummary") {
        return;
    }
    let Some(content) = record.pointer("/message/content") else {
        problems.note(format!("{} record with no message content", a(kind)));
        return;
    };
    let blocks = match content {
        Value::String(text) if kind == "user" => {
            push(SessionEventKind::Prompt(text.clone()));
            return;
        }
        Value::Array(blocks) => blocks,
        _ => {
            problems.note(format!(
                "{} message whose content is not a list of blocks",
                a(kind)
            ));
            return;
        }
    };
    for block in blocks {
        let block_kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match (kind, block_kind) {
            ("user", "text") => push(SessionEventKind::Prompt(str_at(block, "text").into())),
            ("user", "image" | "document") => {}
            ("user", "tool_result") => {
                let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    problems.note("a tool result with no tool_use_id");
                    continue;
                };
                let failed = block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(agent_id) = record
                    .pointer("/toolUseResult/agentId")
                    .and_then(Value::as_str)
                {
                    subagent_calls
                        .entry(agent_id.into())
                        .or_insert_with(|| id.into());
                }
                push(SessionEventKind::ToolResult(ToolResult {
                    call_id: id.into(),
                    ok: Some(!failed),
                    bytes: super::output_bytes(&block["content"]),
                    preview: super::output_preview(&block["content"]),
                }));
            }
            ("assistant", "text") => push(SessionEventKind::Text(str_at(block, "text").into())),
            ("assistant", "thinking") => {
                push(SessionEventKind::Thought(str_at(block, "thinking").into()))
            }
            ("assistant", "redacted_thinking") => push(SessionEventKind::Thought(String::new())),
            ("assistant", "tool_use") => {
                let (Some(id), Some(name)) = (
                    block.get("id").and_then(Value::as_str),
                    block.get("name").and_then(Value::as_str),
                ) else {
                    problems.note("a tool call with no id or name");
                    continue;
                };
                let args = &block["input"];
                let target = tool_target(args);
                let class = tool_classes::classify(tool_classes::CLAUDE, name, target, problems);
                push(SessionEventKind::ToolCall(ToolCall {
                    id: id.into(),
                    name: name.into(),
                    class,
                    target: target.map(str::to_owned),
                    title: tool_title(name, args),
                    subagents: Vec::new(),
                }));
            }
            _ => problems.note(format!("an unknown {kind} content block \"{block_kind}\"")),
        }
    }
}

fn str_at<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply::ReplyPart;
    use crate::transcript::TranscriptTurn;

    #[test]
    fn a_session_log_reads_as_turns() {
        let dir =
            tod_test_util::scratch_dir(format!("tod-claude-transcript-{}", uuid::Uuid::new_v4()));
        let project = dir.join("projects").join("C--work-repo");
        std::fs::create_dir_all(&project).unwrap();
        let lines = [
            r#"{"type":"custom-title","customTitle":"Chat"}"#,
            r#"{"type":"user","message":{"role":"user","content":"Why does it fail?"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"<caveat>"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"x"}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Check the log."}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"ci.log"}}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"..."}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"cargo check\n--all"}}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":"exit 1"}]}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"subagent"}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"A renamed call."}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Only on macOS."}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Fix it."}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t3","name":"Edit","input":{"file_path":"a.rs"}}]}}"#,
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assi",
        ];
        std::fs::write(project.join("s1.jsonl"), lines.join("\n")).unwrap();

        let read = read(&dir, "s1").unwrap().unwrap();
        assert_eq!(
            read.problems,
            vec![super::super::FormatProblem {
                what: "a Claude subagent log with no launching call".into(),
                count: 1,
            }],
            "the detached sidechain is reported but a half-written line is not"
        );
        let transcript = read.transcript;

        let tool = |id: &str, title: &str, status: &str| ReplyPart::Tool {
            id: id.into(),
            title: title.into(),
            status: status.into(),
        };
        assert_eq!(
            transcript.turns,
            vec![
                TranscriptTurn::User {
                    text: "Why does it fail?".into()
                },
                TranscriptTurn::Agent {
                    parts: vec![
                        ReplyPart::Thought {
                            text: "Check the log.".into()
                        },
                        tool("t1", "Read ci.log", "completed"),
                        tool("t2", "`cargo check`", "failed"),
                        ReplyPart::Text {
                            text: "A renamed call.\n\nOnly on macOS.".into()
                        },
                    ]
                },
                TranscriptTurn::User {
                    text: "Fix it.".into()
                },
                TranscriptTurn::Agent {
                    parts: vec![tool("t3", "Edit a.rs", "pending")]
                },
            ]
        );
    }

    #[test]
    fn what_the_reader_does_not_know_is_skipped_and_reported() {
        let dir =
            tod_test_util::scratch_dir(format!("tod-claude-transcript-{}", uuid::Uuid::new_v4()));
        let project = dir.join("projects").join("C--work-repo");
        std::fs::create_dir_all(&project).unwrap();
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"Hi."}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"hologram","x":1},{"type":"text","text":"Hello."}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"hologram","x":2}]}}"#,
            r#"{"type":"telepathy","data":1}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":{"text":"x"}}}"#,
            "not json at all",
            r#"{"type":"user","message":{"role":"user","content":"Bye."}}"#,
        ];
        std::fs::write(project.join("s1.jsonl"), lines.join("\n") + "\n").unwrap();

        let read = read(&dir, "s1").unwrap().unwrap();

        assert_eq!(
            read.problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec![
                "a line that is not JSON",
                "an assistant message whose content is not a list of blocks",
                "an unknown assistant content block \"hologram\" (2 times)",
                "an unknown record type \"telepathy\"",
            ]
        );
        assert_eq!(read.transcript.turns.len(), 3, "the rest still reads");
        assert_eq!(read.transcript.turns[1].text(), "Hello.");
    }

    #[test]
    fn session_bookkeeping_records_are_known() {
        let dir = tod_test_util::scratch_dir("tod-claude-bookkeeping");
        let path = dir.join("s1.jsonl");
        std::fs::write(
            &path,
            [
                r#"{"type":"api-request-route","provider":"anthropic","credential":"login","sessionId":"s1"}"#,
                r#"{"type":"isolation-latch","side":"connectors","sessionId":"s1"}"#,
                r#"{"type":"session-owner","accountUuid":"a","organizationUuid":"o","sessionId":"s1"}"#,
                r#"{"type":"tools-used","tools":["Bash"],"sessionId":"s1"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        let read = read_session(&path, "s1").unwrap().into_transcript();
        assert_eq!(read.problems, vec![]);
        assert!(read.transcript.turns.is_empty());
    }

    #[test]
    fn usage_counts_each_response_once_with_its_subagents() {
        let dir =
            tod_test_util::scratch_dir(format!("tod-claude-transcript-{}", uuid::Uuid::new_v4()));
        let project = dir.join("projects").join("C--work-repo");
        std::fs::create_dir_all(project.join("s1").join("subagents")).unwrap();
        let usage = |input, output, read, write| {
            format!(
                r#"{{"input_tokens":{input},"output_tokens":{output},"cache_read_input_tokens":{read},"cache_creation_input_tokens":{write},"cache_creation":{{"ephemeral_1h_input_tokens":{write}}},"output_tokens_details":{{"thinking_tokens":1}},"server_tool_use":{{"web_search_requests":1}}}}"#
            )
        };
        let assistant = |id: &str, model: &str, usage: &str, block: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"id":"{id}","model":"{model}","role":"assistant","usage":{usage},"content":[{block}]}}}}"#
            )
        };
        let text = r#"{"type":"text","text":"x"}"#;
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"Hi."}}"#.to_string(),
            // One response, written as a record per block.
            assistant(
                "m1",
                "opus",
                &usage(2, 5, 100, 10),
                r#"{"type":"thinking","thinking":"t"}"#,
            ),
            assistant("m1", "opus", &usage(2, 9, 100, 10), text),
            assistant("m2", "haiku", &usage(3, 4, 200, 0), text),
            assistant("m3", "<synthetic>", &usage(0, 0, 0, 0), text),
            r#"{"type":"cost-state","startTime":1,"totalCostUSD":0.5,"totalAPIDuration":900}"#
                .to_string(),
        ];
        std::fs::write(project.join("s1.jsonl"), lines.join("\n") + "\n").unwrap();
        std::fs::write(
            project.join("s1").join("subagents").join("agent-a.jsonl"),
            assistant("m4", "haiku", &usage(1, 1, 0, 0), text) + "\n",
        )
        .unwrap();

        let read = read(&dir, "s1").unwrap().unwrap();
        assert_eq!(
            read.problems,
            vec![super::super::FormatProblem {
                what: "a Claude subagent log with no launching call".into(),
                count: 1,
            }]
        );
        let usage = read.transcript.usage.unwrap();
        assert_eq!(usage.total.requests, 3);
        assert_eq!(usage.total.input, 2 + 3 + 1);
        assert_eq!(usage.total.output, 9 + 4 + 1);
        assert_eq!(usage.total.cache_read, 300);
        assert_eq!(usage.total.cache_write, 10);
        assert_eq!(usage.total.cache_write_1h, 10);
        assert_eq!(usage.total.thinking, 3);
        assert_eq!(usage.total.web_searches, 3);
        assert_eq!(usage.by_model["opus"].output, 9);
        assert_eq!(usage.by_model["haiku"].requests, 2);
        assert_eq!(usage.subagents.requests, 1);
        assert_eq!(usage.context_tokens, Some(3 + 200));
        // The latest main-chain response's, not a subagent's or a stand-in's.
        assert_eq!(usage.model.as_deref(), Some("haiku"));
        assert_eq!(usage.cost.as_ref().map(crate::Cost::amount), Some(0.5));
        assert_eq!(usage.api_duration_ms, Some(900));
    }

    #[test]
    fn normalizes_timed_results_compaction_and_linked_subagents() {
        let dir = tod_test_util::scratch_dir("tod-claude-normalized-session");
        let path = dir.join("s1.jsonl");
        let children = dir.join("s1/subagents");
        std::fs::create_dir_all(&children).unwrap();
        std::fs::write(&path, r#"{"type":"assistant","timestamp":"2026-12-09T08:00:01Z","message":{"id":"m1","model":"haiku","usage":{"input_tokens":10,"output_tokens":2},"content":[{"type":"tool_use","id":"t1","name":"Agent","input":{"prompt":"Read it."}}]}}
{"type":"assistant","timestamp":"2026-12-09T08:00:02Z","message":{"id":"m1","model":"haiku","usage":{"input_tokens":10,"output_tokens":7},"content":[{"type":"text","text":"Started."}]}}
{"type":"user","timestamp":"2026-12-09T08:00:03Z","toolUseResult":{"agentId":"a1"},"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"é","is_error":true}]}}
{"type":"system","subtype":"compact_boundary","timestamp":"2026-12-09T08:00:04Z"}
"#).unwrap();
        std::fs::write(
            children.join("agent-a1.jsonl"),
            r#"{"type":"user","isSidechain":true,"message":{"content":"Read it."}}
{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"Read it."}]}}
"#,
        )
        .unwrap();

        let read = read_session(&path, "s1").unwrap();
        assert!(read.problems.is_empty());
        let events = &read.session.events;
        let SessionEventKind::ToolCall(call) = &events[0].kind else {
            panic!("expected a tool call");
        };
        assert_eq!(call.name, "Agent");
        assert_eq!(call.subagents[0].id.as_deref(), Some("a1"));
        assert_eq!(call.subagents[0].events.len(), 2);
        assert!(
            matches!(&events[1].kind, SessionEventKind::Usage { counts, .. } if counts.output == 7)
        );
        assert_eq!(read.session.tool_result("t1").unwrap().ok, Some(false));
        assert_eq!(read.session.tool_result("t1").unwrap().bytes, 2);
        assert_eq!(events[3].timestamp, "2026-12-09T08:00:03Z".parse().ok());
        assert_eq!(events[4].kind, SessionEventKind::Compaction);
    }

    #[test]
    fn a_session_with_no_log_reads_as_absent() {
        let dir =
            tod_test_util::scratch_dir(format!("tod-claude-transcript-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("projects").join("p")).unwrap();
        assert!(read(&dir, "missing").unwrap().is_none());
    }
}
