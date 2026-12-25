use super::{Problems, ToolClass};

use ToolClass::{Edit, Other, Read, Search, Shell, Subagent, TodCli};

pub(super) const CLAUDE: &[(&str, ToolClass)] = &[
    ("Agent", Subagent),
    ("Task", Subagent),
    ("Bash", Shell),
    ("Edit", Edit),
    ("MultiEdit", Edit),
    ("NotebookEdit", Edit),
    ("Write", Edit),
    ("Glob", Search),
    ("Grep", Search),
    ("WebSearch", Search),
    ("Read", Read),
    ("WebFetch", Read),
    ("AskUserQuestion", Other),
    ("ExitPlanMode", Other),
    ("Skill", Other),
    ("TaskCreate", Other),
    ("TaskGet", Other),
    ("TaskList", Other),
    ("TaskStop", Other),
    ("TaskUpdate", Other),
    ("TodoWrite", Other),
    ("ToolSearch", Other),
];

pub(super) const CODEX: &[(&str, ToolClass)] = &[
    ("exec_command", Shell),
    ("shell", Shell),
    ("shell_command", Shell),
    ("apply_patch", Edit),
    ("read_file", Read),
    ("search", Search),
    ("list_dir", Search),
    ("web_search", Search),
    ("spawn_agent", Subagent),
    ("send_input", Subagent),
    ("resume_agent", Subagent),
    ("wait_agent", Subagent),
    ("close_agent", Subagent),
    ("exec", Other),
    ("js", Other),
    ("request_user_input", Other),
    ("update_plan", Other),
    ("wait", Other),
    ("write_stdin", Other),
];

pub(super) fn classify(
    tools: &[(&str, ToolClass)],
    name: &str,
    target: Option<&str>,
    problems: &mut Problems,
) -> ToolClass {
    match tools.iter().find(|(tool, _)| *tool == name) {
        Some((_, Shell)) => shell_class(target),
        Some((_, class)) => *class,
        // A connector's tool: which ones there are is the user's setup, not
        // the transcript's format.
        None if name.starts_with("mcp__") => Other,
        None => {
            problems.note(format!("unknown tool \"{name}\""));
            Other
        }
    }
}

fn shell_class(command: Option<&str>) -> ToolClass {
    // Classify the leading executable, without evaluating shell syntax.
    let mut words = command.unwrap_or_default().split_ascii_whitespace();
    match words.next() {
        Some("tod-cli") => TodCli,
        Some("rg" | "grep" | "find" | "ls") => Search,
        Some("cat" | "head") => Read,
        Some("sed") if words.next() == Some("-n") => Read,
        _ => Shell,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, SessionEventKind, read_claude_session, read_codex_session};

    #[test]
    fn connector_tools_are_not_a_format_change() {
        let mut problems = Problems::default();
        assert_eq!(classify(CLAUDE, "mcp__claude_ai_Notion__notion-search", None, &mut problems), Other);
        assert_eq!(classify(CLAUDE, "ToolSearch", None, &mut problems), Other);
        assert_eq!(classify(CODEX, "wait", None, &mut problems), Other);
        assert!(problems.into_vec().is_empty());
    }

    #[test]
    fn equivalent_work_has_the_same_tool_classes_on_both_platforms() {
        let dir = tod_test_util::scratch_dir("tod-transcript-tool-classes");
        let claude = dir.join("claude.jsonl");
        let codex = dir.join("codex.jsonl");
        let mut claude_rows = String::new();
        let mut codex_rows =
            String::from("{\"type\":\"session_meta\",\"payload\":{\"id\":\"demo\"}}\n");
        let examples = [
            (
                "Read",
                "read_file",
                serde_json::json!({"path":"lib.rs"}),
                Read,
            ),
            (
                "Grep",
                "search",
                serde_json::json!({"pattern":"fn main"}),
                Search,
            ),
            (
                "Edit",
                "apply_patch",
                serde_json::json!({"path":"lib.rs"}),
                Edit,
            ),
            (
                "Agent",
                "spawn_agent",
                serde_json::json!({"prompt":"Read the docs"}),
                Subagent,
            ),
            (
                "Bash",
                "shell",
                serde_json::json!({"command":"tod-cli help"}),
                TodCli,
            ),
            (
                "Bash",
                "shell",
                serde_json::json!({"command":"cargo test"}),
                Shell,
            ),
            (
                "Bash",
                "shell",
                serde_json::json!({"command":"sed -n '1p' lib.rs"}),
                Read,
            ),
            (
                "Bash",
                "shell",
                serde_json::json!({"command":"rg entry"}),
                Search,
            ),
            ("unknown", "unknown", serde_json::json!({}), Other),
        ];
        for (n, (left, right, args, _)) in examples.iter().enumerate() {
            let id = format!("call-{n}");
            let claude = serde_json::json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "name": left, "id": id, "input": args}]}
            });
            claude_rows.push_str(&format!("{claude}\n"));
            let codex = serde_json::json!({
                "type": "response_item",
                "payload": {"type": "function_call", "name": right, "call_id": id, "arguments": args.to_string()}
            });
            codex_rows.push_str(&format!("{codex}\n"));
        }
        std::fs::write(&claude, claude_rows).unwrap();
        std::fs::write(&codex, codex_rows).unwrap();
        let claude = read_claude_session(&claude, "demo").unwrap();
        let codex = read_codex_session(&codex).unwrap();

        let classes = |session: &Session| {
            session
                .events
                .iter()
                .filter_map(|event| match &event.kind {
                    SessionEventKind::ToolCall(call) => Some(call.class),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let expected = examples.map(|(_, _, _, class)| class);
        assert_eq!(classes(&claude.session), expected);
        assert_eq!(classes(&codex.session), expected);
        assert_eq!(claude.problems, codex.problems);
        assert_eq!(claude.problems[0].what, "unknown tool \"unknown\"");
        assert_eq!(claude.problems[0].count, 1);
    }
}
