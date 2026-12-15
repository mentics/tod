//! A `broken` request about a test or lint command that hung.
//!
//! Several nodes share one dev container, and a project's test and lint
//! runners take a lock on the checkout or a database suffix that the process
//! holding it may never release (an interrupted run left running in the
//! container, a lock whose holder's pid is from another pid namespace).
//! The next run then waits with no output until the agent's own tool gives up
//! (exit 130 or 124) and the agent used to file a `broken` request: a stop for
//! the user over what is a stuck or contended run, which an agent clears by
//! looking for the holder in the container and running again. [`refusal`]
//! sends the first [`MAX_REFUSALS`] such requests per node back to the agent
//! with that advice, and each is recorded on the node's Activity with the
//! command, the place and the error (which carries the duration), so the
//! count of them per container is the measure that shows the pattern. After
//! that the request reaches the user, who now sees it was tried.

/// How many such requests per node are sent back before one reaches the user.
pub const MAX_REFUSALS: usize = 2;

/// The title of the node-timeline entry each refusal leaves; the count of
/// them is what bounds the refusals, and per container the hang statistic.
pub const REFUSAL_NOTE_TITLE: &str = "Request refused: command hung";

/// Phrases in `--error` (or `--command`) that say a run hung or was cut off
/// rather than failed.
const SYMPTOMS: &[&str] = &[
    "hung",
    "hangs",
    "hanging",
    "no output",
    "timed out",
    "timeout",
    "exit 130",
    "exit code 130",
    "exit 124",
    "exit code 124",
    "another run holds",
    "another test run",
    "owns database suffix",
    "interrupted",
];

/// Programs whose failure to answer is never the user's to fix, whatever the
/// error says: tod's own, and the container runtime itself.
const NOT_THIS: &[&str] = &["tod-cli", "tod", "docker", "docker-compose"];

/// Whether `command` and `error` read as a hung or contended run.
pub fn is_hang(command: &str, error: &str) -> bool {
    let first = command.split_whitespace().next().unwrap_or("");
    let program = first.rsplit('/').next().unwrap_or(first);
    if NOT_THIS.contains(&program) {
        return false;
    }
    let error = error.to_lowercase();
    SYMPTOMS.iter().any(|s| error.contains(s))
}

/// What the agent is sent back to do.
pub const REFUSAL: &str = "not recorded: a run that hangs with no output, or says another run holds the checkout, is a \
    stuck or contended run, not something the user can fix. Several nodes share this container, and an earlier run of \
    yours or another node's may still be in it. Look in the container for what holds it (`ps -eo pid,etime,args | grep -E \
    'pytest|flagship-lint|uv run'`; a lock's recorded pid may be from another pid namespace, so trust `ps` and `fuser`/`lsof` \
    on the lock file, not the pid in the message). Stop only your own stale runs (this node's checkout path in their args), \
    never another node's, then run the command again with `timeout 600` in front so it ends with output instead of hanging, \
    and wait a minute and retry if another node's run holds it. Ask only if it hangs again after that.";

/// The refusal for a `broken` request, if it is one an agent may not raise yet.
/// `refused` is how many times this node's such requests were refused before.
pub fn refusal(reason: &str, command: &str, error: &str, refused: usize) -> Option<&'static str> {
    (reason == "broken" && refused < MAX_REFUSALS && is_hang(command, error)).then_some(REFUSAL)
}

/// The Activity note a refusal leaves: the command, where it ran and the error
/// the agent saw (the duration is in it), so a hang is visible with its cause.
pub fn note_text(protocol: Option<&str>, place: &str, command: &str, error: &str) -> String {
    format!(
        "A {} session's request was sent back: `{}` hung in {place}. Its error: {}",
        protocol.unwrap_or("agent"),
        command.trim(),
        error.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hung_pytest_or_lint_is_sent_back_twice_then_reaches_the_user() {
        for (command, error) in [
            ("uv run --no-sync pytest tests/", "hung with no output; exit 130"),
            ("flagship-lint", "another run holds this checkout (f60d27e0568b 2)"),
            ("flagship-lint", "exit 124 after 600s"),
        ] {
            assert!(refusal("broken", command, error, 0).is_some(), "{command}");
            assert!(refusal("broken", command, error, MAX_REFUSALS - 1).is_some());
            assert!(refusal("broken", command, error, MAX_REFUSALS).is_none());
        }
    }

    #[test]
    fn real_failures_and_other_reasons_pass_through() {
        assert!(refusal("broken", "pytest", "1 failed: assertion error", 0).is_none());
        assert!(refusal("access", "pytest", "hung", 0).is_none());
        assert!(refusal("broken", "tod-cli plan list", "timed out", 0).is_none());
        assert!(refusal("broken", "docker exec app true", "hung", 0).is_none());
    }

    #[test]
    fn the_note_names_the_command_the_place_and_the_error() {
        let note = note_text(Some("implementation"), "container workspace-dev-app-1", "flagship-lint ", "hung 600s");
        assert!(note.contains("`flagship-lint`") && note.contains("workspace-dev-app-1") && note.contains("hung 600s"));
    }
}
