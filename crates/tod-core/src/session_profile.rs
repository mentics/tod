//! Operator diagnostics for one conversation's normalized session.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;
use tod_agent::{SessionEventKind, TokenCounts, ToolClass};
use tod_store::conversation::Conversation;
use tod_store::fleet::session_files;

#[derive(Serialize)]
pub struct Profile {
    pub platform: &'static str,
    pub prompts: usize,
    pub text_blocks: usize,
    pub thoughts: usize,
    pub calls: BTreeMap<&'static str, usize>,
    pub results: usize,
    pub failed_results: usize,
    pub unknown_results: usize,
    pub result_bytes: usize,
    pub compactions: usize,
    pub usage: Option<TokenCounts>,
    pub problems: Vec<String>,
}

pub fn read(root: &Path, conversation: &Conversation) -> Result<Profile> {
    let located = session_files::locate(root, conversation)?;
    let read = located.read()?;
    let mut problems = located.search_problems;
    problems.extend(read.problems.iter().map(ToString::to_string));
    let mut profile = Profile {
        platform: located.platform.label(),
        prompts: 0,
        text_blocks: 0,
        thoughts: 0,
        calls: [
            ToolClass::Read,
            ToolClass::Search,
            ToolClass::Edit,
            ToolClass::Shell,
            ToolClass::TodCli,
            ToolClass::Subagent,
            ToolClass::Other,
        ]
        .into_iter()
        .map(|class| (class_name(class), 0))
        .collect(),
        results: 0,
        failed_results: 0,
        unknown_results: 0,
        result_bytes: 0,
        compactions: 0,
        usage: read.session.usage.map(|usage| usage.total),
        problems,
    };
    for event in &read.session.events {
        match &event.kind {
            SessionEventKind::Prompt(_) => profile.prompts += 1,
            SessionEventKind::Text(_) => profile.text_blocks += 1,
            SessionEventKind::Thought(_) => profile.thoughts += 1,
            SessionEventKind::ToolCall(call) => {
                *profile.calls.entry(class_name(call.class)).or_default() += 1
            }
            SessionEventKind::ToolResult(result) => {
                profile.results += 1;
                profile.result_bytes += result.bytes;
                match result.ok {
                    Some(false) => profile.failed_results += 1,
                    None => profile.unknown_results += 1,
                    Some(true) => {}
                }
            }
            SessionEventKind::Compaction => profile.compactions += 1,
            SessionEventKind::Usage { .. } => {}
        }
    }
    Ok(profile)
}

fn class_name(class: ToolClass) -> &'static str {
    match class {
        ToolClass::Read => "read",
        ToolClass::Search => "search",
        ToolClass::Edit => "edit",
        ToolClass::Shell => "shell",
        ToolClass::TodCli => "tod-cli",
        ToolClass::Subagent => "subagent",
        ToolClass::Other => "other",
    }
}

impl Profile {
    pub fn text(&self) -> String {
        let mut lines = vec![
            format!("Platform: {}", self.platform),
            format!(
                "Prompts: {} | text blocks: {} | thoughts: {} | compactions: {}",
                self.prompts, self.text_blocks, self.thoughts, self.compactions
            ),
            format!(
                "Calls: {}",
                self.calls
                    .iter()
                    .map(|(class, n)| format!("{class} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            format!(
                "Results: {} | failed: {} | unknown outcome: {} | bytes: {}",
                self.results, self.failed_results, self.unknown_results, self.result_bytes
            ),
            self.usage.as_ref().map_or_else(
                || "Tokens: unavailable".to_string(),
                |usage| {
                    format!(
                        "Tokens: input {} | cache read {} | cache write {} | output {}",
                        usage.input, usage.cache_read, usage.cache_write, usage.output
                    )
                },
            ),
        ];
        lines.extend(
            self.problems
                .iter()
                .map(|problem| format!("Format or source problem: {problem}")),
        );
        lines.join("\n")
    }
}
