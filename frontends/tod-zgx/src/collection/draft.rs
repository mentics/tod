//! A ready draft in Resolve blockers (`doc/redesign/supervision.md`,
//! REQ-BLOCKERS-01): the user chooses a reviewer and a priority and marks it
//! ready, or sends it back with a note. The panel only asks; the work is
//! `tod_core::draft_handoff`'s, reached through [`Drafts`] off the UI thread.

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

pub(crate) use tod_core::draft_handoff::{Draft, Reviewer};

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
                    why_ready: "tod's review of its head is clean, its checks pass, and nothing is left for an agent.".into(),
                    warnings: vec!["It is behind its base; marking it ready merges the base in first.".into()],
                    brief: Some(tod_core::draft_handoff::DraftBrief {
                        id: uuid::Uuid::nil(),
                        node_id: uuid::Uuid::nil(),
                        head: "abcdef1234".into(),
                        summary: "Adds retries to the export call.".into(),
                        diagram: Some(tod_core::draft_handoff::BriefDiagram {
                            parts: vec![
                                tod_core::draft_handoff::BriefPart {
                                    id: "export".into(),
                                    label: "Export call".into(),
                                    value: Some("3 retries".into()),
                                    state: "changed".into(),
                                    why: Some("Where the retries are added".into()),
                                    code: Some("src/export.rs:40".into()),
                                },
                                tod_core::draft_handoff::BriefPart {
                                    id: "ui".into(),
                                    label: "Export button".into(),
                                    value: None,
                                    state: "affected".into(),
                                    why: None,
                                    code: None,
                                },
                            ],
                            links: Vec::new(),
                        }),
                        created_at: 0,
                    }),
                    brief_stale: true,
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
    fn cycling_goes_through_none() {
        let choices = vec!["a".to_string(), "b".to_string()];
        assert_eq!(cycle(&choices, None).map(String::as_str), Some("a"));
        assert_eq!(cycle(&choices, Some("a")).map(String::as_str), Some("b"));
        assert_eq!(cycle(&choices, Some("b")), None);
        assert_eq!(cycle(&[], None), None);
    }
}
