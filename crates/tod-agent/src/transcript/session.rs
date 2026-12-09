//! The platform-independent record behind a displayed transcript.

use chrono::{DateTime, Utc};

use super::Transcript;
use crate::usage::{TokenCounts, TokenUsage};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub id: Option<String>,
    /// The opening work directory named by the session's own log.
    pub cwd: Option<String>,
    /// Events in source order, even when records share a timestamp.
    pub events: Vec<SessionEvent>,
    /// Subagent logs present in the source that could not be matched to a call.
    pub unattached_subagents: Vec<Session>,
    /// Session totals as reported by the platform, including any subagents.
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEvent {
    /// Missing when the source supplies no valid timestamp.
    pub timestamp: Option<DateTime<Utc>>,
    pub kind: SessionEventKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEventKind {
    Prompt(String),
    Text(String),
    Thought(String),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    Compaction,
    /// Usage for one assistant response, which can span several log records.
    Usage {
        model: Option<String>,
        counts: TokenCounts,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolClass {
    Read,
    Search,
    Edit,
    Shell,
    TodCli,
    Subagent,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub class: ToolClass,
    /// The path, search pattern, or command, when the tool supplies one.
    pub target: Option<String>,
    /// The platform reader's display title.
    pub title: String,
    /// Logs from subagents started by this call.
    pub subagents: Vec<Session>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub call_id: String,
    /// None when the record has output without a success or failure signal.
    pub ok: Option<bool>,
    /// Size of the recorded output in bytes.
    pub bytes: usize,
    /// A short plain-text excerpt for a session efficiency read.
    pub preview: Option<String>,
}

impl Session {
    /// Results are separate events so they retain their own time and order
    /// when several calls are in flight. Match them within this session.
    pub fn tool_result(&self, call_id: &str) -> Option<&ToolResult> {
        if call_id.is_empty() {
            return None;
        }
        self.events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                SessionEventKind::ToolResult(result) if result.call_id == call_id => Some(result),
                _ => None,
            })
    }

    /// Preserve the existing transcript's turn grouping and update each
    /// displayed tool call in place when its result arrives.
    pub fn to_transcript(&self) -> Transcript {
        let mut transcript = Transcript {
            usage: self.usage.clone(),
            ..Transcript::default()
        };
        for event in &self.events {
            match &event.kind {
                SessionEventKind::Prompt(text) => transcript.push_prompt(text),
                SessionEventKind::Text(text) => transcript.push_block(false, text),
                SessionEventKind::Thought(text) => transcript.push_block(true, text),
                SessionEventKind::ToolCall(call) => {
                    transcript.push_tool(&call.id, &call.title, "pending");
                }
                SessionEventKind::ToolResult(result) => {
                    let status = match result.ok {
                        Some(false) => "failed",
                        _ => "completed",
                    };
                    transcript.push_tool(&result.call_id, "", status);
                }
                SessionEventKind::Compaction | SessionEventKind::Usage { .. } => {}
            }
        }
        transcript
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReplyPart;
    use crate::TranscriptTurn;

    #[test]
    fn projects_tool_results_in_place_without_exposing_metadata() {
        let call = ToolCall {
            id: "read-1".into(),
            name: "Read".into(),
            class: ToolClass::Read,
            target: Some("a.rs".into()),
            title: "Read a.rs".into(),
            subagents: Vec::new(),
        };
        let result = ToolResult {
            call_id: call.id.clone(),
            ok: Some(false),
            bytes: 23,
            preview: None,
        };
        let counts = TokenCounts {
            input: 10,
            ..TokenCounts::default()
        };
        let session = Session {
            cwd: None,
            id: Some("session-1".into()),
            events: [
                SessionEventKind::Prompt("Find it.".into()),
                SessionEventKind::Thought("Look in the source.".into()),
                SessionEventKind::ToolCall(call),
                SessionEventKind::Text("Looking.".into()),
                SessionEventKind::ToolResult(result.clone()),
                SessionEventKind::Compaction,
                SessionEventKind::Usage {
                    model: None,
                    counts: counts.clone(),
                },
            ]
            .map(|kind| SessionEvent {
                timestamp: None,
                kind,
            })
            .to_vec(),
            unattached_subagents: Vec::new(),
            usage: Some(TokenUsage {
                total: counts,
                ..TokenUsage::default()
            }),
        };

        assert_eq!(session.tool_result("read-1"), Some(&result));
        let transcript = session.to_transcript();
        assert_eq!(transcript.usage, session.usage);
        assert_eq!(
            transcript.turns,
            [
                TranscriptTurn::User {
                    text: "Find it.".into(),
                },
                TranscriptTurn::Agent {
                    parts: vec![
                        ReplyPart::Thought {
                            text: "Look in the source.".into(),
                        },
                        ReplyPart::Tool {
                            id: "read-1".into(),
                            title: "Read a.rs".into(),
                            status: "failed".into(),
                        },
                        ReplyPart::Text {
                            text: "Looking.".into(),
                        },
                    ],
                },
            ]
        );
    }
}
