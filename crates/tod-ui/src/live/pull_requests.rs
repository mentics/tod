//! The data root's side of a task's pull requests (`tod_core::pr_panel`): it
//! calls GitHub, so all of it runs off the UI thread.

use std::{rc::Rc, time::Duration};

use tod_core::{pr_actions, pr_choices, pr_panel};

use super::{Backend, refuse_write};
use crate::collection::{
    draft::{Pending, joined},
    pull_requests::Ops,
};

/// How long a task stays selected before its pull requests are read: passing
/// over rows asks GitHub nothing.
const SETTLE: Duration = Duration::from_millis(250);

fn refused<T: 'static>(error: String) -> Pending<T> {
    Box::pin(async move { Err(error) })
}

impl Backend {
    /// How the inspector reads and changes a task's pull requests.
    pub fn pull_request_ops(&self) -> Ops {
        let (wait, links, load, choose, labels, reviewers, send) =
            (self.clone(), self.clone(), self.clone(), self.clone(), self.clone(), self.clone(), self.clone());
        Ops {
            settle: Rc::new(move || {
                joined(wait.runtime.spawn(async {
                    tokio::time::sleep(SETTLE).await;
                    Ok(())
                }))
            }),
            links: Rc::new(move |node| {
                let access = links.fleet_access();
                joined(links.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| {
                        fleet
                            .read(|conn| pr_panel::links(conn, node))
                            .map_err(|error| format!("Could not read the task's pull requests: {error:#}"))
                    })
                }))
            }),
            load: Rc::new(move |node, which, again| {
                let access = load.fleet_access();
                joined(load.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| pr_panel::load(fleet.paths().root(), fleet, node, which, again))
                }))
            }),
            choose: Rc::new(move |pr, choice| {
                if let Err(error) = refuse_write("Choosing what to send to GitHub") {
                    return refused(error);
                }
                let access = choose.fleet_access();
                joined(choose.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| pr_choices::store_choice(fleet.paths().root(), &pr, &choice))
                }))
            }),
            labels: Rc::new(move |pr| {
                let access = labels.fleet_access();
                joined(labels.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| pr_actions::refresh_labels(fleet.paths().root(), &pr))
                }))
            }),
            reviewers: Rc::new(move |pr| {
                let access = reviewers.fleet_access();
                joined(reviewers.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| pr_actions::refresh_reviewers(fleet.paths().root(), &pr))
                }))
            }),
            send: Rc::new(move |node, facts, choice| {
                // GitHub is not the store, whose own writer would refuse.
                if let Err(error) = refuse_write("Updating the pull request") {
                    return refused(error);
                }
                let access = send.fleet_access();
                joined(send.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| pr_panel::send(fleet.paths().root(), fleet, node, &facts, &choice))
                }))
            }),
        }
    }
}
