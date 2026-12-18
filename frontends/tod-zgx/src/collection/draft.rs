//! A ready draft in Resolve blockers (`doc/redesign/supervision.md`,
//! REQ-BLOCKERS-01): the user chooses a reviewer and a priority and marks it
//! ready, or sends it back with a note. The panel only asks; the data root's
//! side ([`Drafts`]) does it, off the UI thread.

use std::{future::Future, pin::Pin, rc::Rc};

/// Work for the data root, awaited on the UI's task spawner.
pub(crate) type Pending<T> = Pin<Box<dyn Future<Output = Result<T, String>>>>;

/// A worker's result, as [`Pending`].
pub(crate) fn joined<T: 'static>(handle: tokio::task::JoinHandle<Result<T, String>>) -> Pending<T> {
    Box::pin(async move { handle.await.unwrap_or_else(|error| Err(format!("The draft worker failed. {error}"))) })
}

/// The result if `pending` is already done, else `pending` to await: work
/// that needs no worker (the smoke test's) is applied at once.
pub(crate) fn now<T>(mut pending: Pending<T>) -> Result<Result<T, String>, Pending<T>> {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match pending.as_mut().poll(&mut context) {
        std::task::Poll::Ready(result) => Ok(result),
        std::task::Poll::Pending => Err(pending),
    }
}

/// Someone who can be asked to review the draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reviewer {
    pub login: String,
    /// What the menu shows: the name, then the login.
    pub label: String,
}

/// What the panel needs to know about a task's draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Draft {
    pub url: String,
    /// GitHub's suggestions first.
    pub reviewers: Vec<Reviewer>,
    /// The repository's priority labels ([`is_priority`]).
    pub priorities: Vec<String>,
    /// The priority label the pull request has now.
    pub priority: Option<String>,
}

/// How the panel reaches the data root.
#[derive(Clone)]
pub(crate) struct Drafts {
    /// Read the task's open draft from GitHub.
    pub load: Rc<dyn Fn(String) -> Pending<Draft>>,
    /// Mark the task's draft ready, ask the reviewer (a login), and set the
    /// priority label. Can't be undone: the reviewer has been asked.
    pub mark_ready: Rc<dyn Fn(String, String, Option<String>) -> Pending<()>>,
    /// Send the task back to implementation with the user's note.
    pub send_back: Rc<dyn Fn(String, String) -> Pending<()>>,
}

/// Whether a repository label sets a priority: it names "priority", or is
/// `P0`–`P4` (alone or followed by a separator, as in `P1 - high`).
pub(crate) fn is_priority(label: &str) -> bool {
    let lower = label.trim().to_ascii_lowercase();
    if lower.contains("priority") {
        return true;
    }
    let mut chars = lower.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some('p'), Some('0'..='4'), None | Some(' ' | '-' | ':' | '_' | '/'))
    )
}

/// The pull request's labels with its priority replaced by `priority`
/// (`None` removes it).
pub(crate) fn with_priority(labels: &[String], priority: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = labels.iter().filter(|label| !is_priority(label)).cloned().collect();
    out.extend(priority.map(str::to_string));
    out
}

/// The next choice after `current` in `choices`, then none, then the first
/// again: how R and P step through the reviewers and priorities.
pub(crate) fn cycle<'a>(choices: &'a [String], current: Option<&str>) -> Option<&'a String> {
    match current.and_then(|c| choices.iter().position(|choice| choice == c)) {
        None => choices.first(),
        Some(at) => choices.get(at + 1),
    }
}

/// Drafts for the smoke test: one reviewer and two priorities, every send
/// succeeds and is written to `log`.
pub(crate) fn fixture(log: Rc<std::cell::RefCell<Vec<String>>>) -> Drafts {
    let ready = log.clone();
    Drafts {
        load: Rc::new(|_| {
            Box::pin(async {
                Ok(Draft {
                    url: "https://github.com/example/repo/pull/1".into(),
                    reviewers: vec![Reviewer { login: "reviewer".into(), label: "Reviewer (reviewer)".into() }],
                    priorities: vec!["P1".into(), "P2".into()],
                    priority: None,
                })
            })
        }),
        mark_ready: Rc::new(move |task, reviewer, priority| {
            ready.borrow_mut().push(format!("ready {task} {reviewer} {}", priority.unwrap_or_default()));
            Box::pin(async { Ok(()) })
        }),
        send_back: Rc::new(move |task, note| {
            log.borrow_mut().push(format!("back {task} {note}"));
            Box::pin(async { Ok(()) })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_labels_are_recognised() {
        for label in ["priority: high", "Priority", "P1", "p0", "P2 - medium", "P3: low"] {
            assert!(is_priority(label), "{label}");
        }
        for label in ["bug", "P10", "perf", "Pr", "enhancement"] {
            assert!(!is_priority(label), "{label}");
        }
    }

    #[test]
    fn setting_a_priority_replaces_the_old_one() {
        let labels = vec!["bug".to_string(), "P2".to_string()];
        assert_eq!(with_priority(&labels, Some("P1")), ["bug", "P1"]);
        assert_eq!(with_priority(&labels, None), ["bug"]);
    }

    #[test]
    fn cycling_goes_through_none() {
        let choices = vec!["a".to_string(), "b".to_string()];
        assert_eq!(cycle(&choices, None).map(String::as_str), Some("a"));
        assert_eq!(cycle(&choices, Some("a")).map(String::as_str), Some("b"));
        assert_eq!(cycle(&choices, Some("b")), None);
        assert_eq!(cycle(&[], None), None);
    }
}
