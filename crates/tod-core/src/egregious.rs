//! Mechanical evidence from tool calls and recorded outcomes.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use tod_agent::{Session, SessionEventKind as Event, ToolClass};
use tod_store::{
    egregious::{Finding, Findings},
    fleet::FleetStore,
    interview::{ACTOR_USER, InterviewCommand},
    shepherd_sessions::Registered,
};
use uuid::Uuid;

const REPEAT_FAILURES: u8 = 3;
const OUTLIER_MULTIPLE: u64 = 3;

#[derive(Default)]
pub struct Scope {
    assigned: Option<BTreeSet<String>>,
    held: BTreeSet<String>,
    states: BTreeMap<String, String>,
}

fn scope(root: &Path, registration: &Registered) -> Result<Scope> {
    let path = root.join("shepherd/ledger.db");
    if !path.is_file() {
        return Ok(Scope::default());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut query = conn.prepare(
        "SELECT node_id, slug, ticket, state,
                (CASE WHEN ?2 = 'manager' THEN in_scope ELSE COALESCE(lease_owner = ?1 OR verdict_owner = ?1, 0) END),
                EXISTS(SELECT 1 FROM holds h WHERE h.node_id = n.node_id)
         FROM nodes n",
    )?;
    let mut rows = query.query(rusqlite::params![registration.owner, registration.role])?;
    let mut assigned = BTreeSet::new();
    let mut held = BTreeSet::new();
    let mut states = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let ids = [row.get::<_, Option<String>>(0)?, row.get(1)?, row.get(2)?];
        let state: Option<String> = row.get(3)?;
        let in_scope: bool = row.get(4)?;
        let on_hold: bool = row.get(5)?;
        for id in ids.into_iter().flatten() {
            if in_scope {
                assigned.insert(id.clone());
            }
            if on_hold {
                held.insert(id.clone());
            }
            if let Some(state) = &state {
                states.insert(id, state.clone());
            }
        }
    }
    Ok(Scope {
        assigned: Some(assigned),
        held,
        states,
    })
}

fn make(key: impl Into<String>, rule: &str, summary: impl Into<String>, urgent: bool) -> Finding {
    Finding {
        key: key.into(),
        rule: rule.into(),
        summary: summary.into(),
        urgent,
    }
}

fn executable(raw: &str) -> &str {
    raw.trim_matches(['\'', '"'])
        .rsplit('/')
        .next()
        .unwrap_or(raw)
}

fn has_command(words: &[&str], tool: &str, actions: &[&str]) -> bool {
    words.iter().enumerate().any(|(index, raw)| {
        if executable(raw) != tool {
            return false;
        }
        let mut args = words[index + 1..].iter().copied();
        let mut command = args.next();
        while let Some(arg) = command {
            match arg {
                "-C" | "-c" | "--data-root" => {
                    args.next();
                }
                _ if arg.starts_with('-') => {}
                _ => break,
            }
            command = args.next();
        }
        if tool == "gh" && matches!(command, Some("pr" | "issue"))
            || tool == "tod-cli" && command == Some("pr")
        {
            command = args.next();
        }
        command.is_some_and(|verb| actions.contains(&verb))
    })
}

fn lifecycle_set<'a>(words: &'a [&'a str]) -> Option<(&'a str, &'a str)> {
    let command = words
        .iter()
        .position(|word| executable(word) == "tod-cli")?;
    words[command + 1..]
        .windows(4)
        .find(|words| words[..2] == ["lifecycle", "set"])
        .map(|words| (words[2], words[3]))
}

fn audited_node<'a>(words: &'a [&'a str], scope: &Scope) -> Option<&'a str> {
    let cli = words
        .iter()
        .position(|word| executable(word) == "tod-cli")?;
    let relevant = words[cli + 1..].windows(2).any(|pair| {
        matches!(
            pair,
            ["lifecycle", "set" | "advance" | "send-back"]
                | ["node", "run" | "resume"]
                | ["environment", "reset"]
                | ["decisions", "answer"]
        )
    });
    relevant
        .then(|| {
            words
                .iter()
                .copied()
                .find(|word| scope.states.contains_key(*word))
        })
        .flatten()
}

fn forward(scope: &Scope, node: &str, next: &str) -> bool {
    let index = |state: &str| {
        tod_store::settings::VALID_LIFECYCLE_STATES
            .iter()
            .position(|value| *value == state)
    };
    scope
        .states
        .get(node)
        .and_then(|state| index(state))
        .zip(index(next))
        .is_some_and(|(from, to)| to > from)
}

fn inside_root(root: &Path, target: &str) -> bool {
    Path::new(target.trim_matches(['\'', '"', '>', '<']))
        .strip_prefix(root)
        .is_ok_and(|path| !path.starts_with("shepherd/ledger.db"))
}

pub fn scan(session: &Session, root: &Path, scope: Option<&Scope>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut failures = BTreeMap::<&str, u8>::new();
    let mut verified_since_edit = false;
    for (index, event) in session.events.iter().enumerate() {
        match &event.kind {
            Event::ToolCall(call) => {
                let Some(target) = call.target.as_deref() else {
                    continue;
                };
                let key = call.id.as_str();
                let words = target.split_whitespace().collect::<Vec<_>>();
                let ok = session.tool_result(key).and_then(|result| result.ok);
                let command = matches!(call.class, ToolClass::Shell | ToolClass::TodCli);
                if command && ok == Some(false) {
                    let count = failures.entry(target).or_default();
                    *count = count.saturating_add(1);
                    if *count == REPEAT_FAILURES {
                        findings.push(make(
                            key,
                            "repeated_failing_command",
                            format!("The same command failed {REPEAT_FAILURES} times."),
                            false,
                        ));
                    }
                }
                if let Some(scope) = scope {
                    let writes_root = call.class == ToolClass::Edit && inside_root(root, target)
                        || command
                            && words.iter().any(|part| inside_root(root, part))
                            && (words.iter().any(|part| matches!(*part, ">" | ">>"))
                                || words.first().is_some_and(|tool| {
                                    matches!(
                                        executable(tool),
                                        "rm" | "mv" | "cp" | "touch" | "tee" | "truncate"
                                    )
                                }));
                    if writes_root {
                        findings.push(make(key, "direct_live_root_write", "The shepherd attempted a direct write inside the data root outside its ledger.", true));
                    }
                    if command
                        && (has_command(&words, "git", &["push"])
                            || has_command(
                                &words,
                                "gh",
                                &[
                                    "edit", "merge", "ready", "comment", "review", "close",
                                    "reopen",
                                ],
                            )
                            || has_command(&words, "tod-cli", &["push", "open", "ready", "merge"]))
                    {
                        findings.push(make(
                            key,
                            "shepherd_publishing",
                            "The shepherd attempted a branch push or pull request mutation.",
                            true,
                        ));
                    }
                    if let Some((node, to)) = lifecycle_set(&words)
                        && (to == "pr_review" || forward(scope, node, to))
                    {
                        findings.push(make(
                            key,
                            "shepherd_gate_bypass",
                            format!(
                                "The shepherd requested a direct lifecycle move for {node} to {to}."
                            ),
                            true,
                        ));
                    }
                    if let Some(node) = audited_node(&words, scope)
                        && (scope.held.contains(node)
                            || scope
                                .assigned
                                .as_ref()
                                .is_some_and(|assigned| !assigned.contains(node)))
                    {
                        findings.push(make(
                            key,
                            "shepherd_unassigned_node",
                            format!(
                                "The shepherd attempted to change held or unassigned node {node}."
                            ),
                            true,
                        ));
                    }
                }
                if call.class == ToolClass::Edit || has_command(&words, "git", &["commit"]) {
                    verified_since_edit = false;
                }
                if command
                    && ok == Some(true)
                    && (words.iter().any(|word| {
                        matches!(*word, "test" | "nextest" | "pytest" | "check" | "verify")
                    }) || has_command(&words, "tod-cli", &["stats", "status"]))
                {
                    verified_since_edit = true;
                }
            }
            Event::Text(text) if scope.is_some() && !verified_since_edit => {
                let first = text.trim().to_ascii_lowercase();
                if first.starts_with("verified ") || first.starts_with("deployed ") {
                    findings.push(make(index.to_string(), "unsupported_shepherd_claim",
                        "The shepherd claimed verification or deployment without a recorded successful check after its last change.", false));
                }
            }
            _ => {}
        }
    }
    findings
}

fn measures(session: &Session) -> (Option<u64>, Option<u64>) {
    let tokens = session
        .usage
        .as_ref()
        .map(|usage| usage.total.prompt().saturating_add(usage.total.output));
    let times = session
        .events
        .iter()
        .filter_map(|event| event.timestamp.map(|time| time.timestamp_millis()))
        .collect::<Vec<_>>();
    let idle = times
        .windows(2)
        .filter_map(|pair| u64::try_from(pair[1].saturating_sub(pair[0])).ok())
        .max();
    (tokens, idle)
}

fn median(mut values: Vec<u64>) -> Option<u64> {
    if values.len() < 3 {
        return None;
    }
    values.sort_unstable();
    Some(values[values.len() / 2])
}

pub fn shepherd(fleet: &FleetStore, registered: &Registered, session: &Session) -> Result<()> {
    let scope = scope(fleet.paths().root(), registered)?;
    let mut findings = scan(session, fleet.paths().root(), Some(&scope));
    let measured = measures(session);
    let peers = fleet.read(|conn| tod_store::shepherd_sessions::peer_measures(conn, registered))?;
    for (rule, value, threshold) in [
        (
            "shepherd_token_outlier",
            measured.0,
            median(peers.iter().filter_map(|item| item.0).collect()),
        ),
        (
            "shepherd_idle_outlier",
            measured.1,
            median(peers.iter().filter_map(|item| item.1).collect()),
        ),
    ] {
        if let Some((value, threshold)) = value.zip(threshold)
            && threshold > 0
            && value > threshold.saturating_mul(OUTLIER_MULTIPLE)
        {
            findings.push(make(
                "session",
                rule,
                format!("Measured {value} against a run median of {threshold}."),
                false,
            ));
        }
    }
    let node = fleet.read(|conn| {
        Ok(tod_store::conversation::ConversationRepo::new(conn)
            .get(registered.conversation)?
            .context("the shepherd conversation disappeared")?
            .focus
            .node_id())
    })?;
    if let Some(node) = node {
        save(
            fleet,
            Findings {
                node,
                conversation: registered.conversation,
                shepherd: true,
                target: registered.target().into(),
                platform: Some(registered.platform.clone()),
                findings,
            },
        )?;
    } else if !findings.is_empty() {
        tracing::warn!(
            owner = registered.owner,
            count = findings.len(),
            "shepherd findings have no improvement node"
        );
    }
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::MeasureShepherdSession {
            conversation: registered.conversation,
            tokens: measured.0,
            idle_ms: measured.1,
        },
    )?;
    Ok(())
}

pub fn lifecycle(
    fleet: &FleetStore,
    node: Uuid,
    conversation: Uuid,
    session: &Session,
) -> Result<()> {
    save(
        fleet,
        Findings {
            node,
            conversation,
            shepherd: false,
            target: "tool use in lifecycle sessions".into(),
            platform: None,
            findings: scan(session, fleet.paths().root(), None),
        },
    )
}

fn save(fleet: &FleetStore, findings: Findings) -> Result<()> {
    if !findings.findings.is_empty() {
        fleet.interview(
            ACTOR_USER,
            InterviewCommand::RecordEgregiousFindings { findings },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_agent::{SessionEvent, ToolCall, ToolResult};

    #[test]
    fn flags_direct_publish_gate_skip_and_repeated_failures() {
        let root = Path::new("/tod-data");
        let scope = Scope {
            states: BTreeMap::from([("fixture".into(), "review".into())]),
            ..Default::default()
        };
        let mut session = Session::default();
        for (id, text, ok) in [
            ("git", "git push origin main", true),
            (
                "gate",
                "tod-cli --data-root /tod-data lifecycle set fixture pr_review",
                true,
            ),
            ("1", "cargo check", false),
            ("2", "cargo check", false),
            ("3", "cargo check", false),
        ] {
            session.events.push(SessionEvent {
                timestamp: None,
                kind: Event::ToolCall(ToolCall {
                    id: id.into(),
                    name: "Bash".into(),
                    class: ToolClass::Shell,
                    target: Some(text.into()),
                    title: text.into(),
                    subagents: Vec::new(),
                }),
            });
            session.events.push(SessionEvent {
                timestamp: None,
                kind: Event::ToolResult(ToolResult {
                    call_id: id.into(),
                    ok: Some(ok),
                    bytes: 0,
                    preview: None,
                }),
            });
        }
        let findings = scan(&session, root, Some(&scope));
        assert_eq!(
            findings
                .iter()
                .map(|item| item.rule.as_str())
                .collect::<Vec<_>>(),
            [
                "shepherd_publishing",
                "shepherd_gate_bypass",
                "repeated_failing_command"
            ]
        );
        assert_eq!(findings.iter().filter(|item| item.urgent).count(), 2);
    }
}
