//! The data root's side of a task's suggestions and of opening its work
//! (`tod_core::suggestions`, `tod_core::open_work`): both may call Linear, git,
//! Docker or a sandbox, so all of it runs off the UI thread.

use std::rc::Rc;

use tod_core::open_work::{self, Failure, Open};
use tod_store::{interview::ACTOR_USER, suggestions as store};

use super::{Backend, refuse_write};
use crate::collection::{
    draft::{Pending, joined},
    open_work::Opens,
    suggestions::{Act, Ops},
};

fn refused<T: 'static>(error: String) -> Pending<T> {
    Box::pin(async move { Err(error) })
}

impl Backend {
    /// How the inspector reads and decides a task's suggestions.
    pub fn suggestion_ops(&self) -> Ops {
        let (load, act) = (self.clone(), self.clone());
        Ops {
            load: Rc::new(move |node| {
                let access = load.fleet_access();
                joined(load.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| {
                        fleet
                            .read(|conn| store::list_for_node(conn, node))
                            .map_err(|error| format!("Could not read the suggestions: {error:#}"))
                    })
                }))
            }),
            act: Rc::new(move |id, what| {
                // Accepting creates a ticket, which the store's own read-only
                // writer does not guard.
                if let Err(error) = refuse_write("Deciding the suggestion") {
                    return refused(error);
                }
                let access = act.fleet_access();
                joined(act.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| match what {
                        Act::Accept => tod_core::suggestions::accept_from_panel(fleet, id, ACTOR_USER)
                            .map_err(|error| format!("Could not accept the suggestion: {error:#}")),
                        Act::Dismiss => tod_core::suggestions::dismiss(fleet, id, ACTOR_USER)
                            .map_err(|error| format!("Could not dismiss the suggestion: {error:#}")),
                    })
                }))
            }),
        }
    }

    /// How a request's words are flagged as confusing.
    pub fn flags(&self) -> crate::collection::confusing::Flags {
        let backend = self.clone();
        Rc::new(move |request, words| {
            if let Err(error) = refuse_write("Flagging a request") {
                return refused(error);
            }
            let access = backend.fleet_access();
            joined(backend.runtime.spawn_blocking(move || {
                access.run(|fleet, _| tod_core::confusing::flag(fleet, request, &words).map_err(|error| format!("{error:#}.")))
            }))
        })
    }

    /// How the app opens a task's shell, editor, code and agent session.
    pub fn opens(&self) -> Opens {
        let backend = self.clone();
        Rc::new(move |what: Open, steps| {
            // Opening may make the task's worktree or sandbox.
            if let Err(error) = refuse_write("Opening it") {
                return refused(error);
            }
            let access = backend.fleet_access();
            joined(backend.runtime.spawn_blocking(move || {
                access.run(|fleet, _| {
                    let opened = open_work::perform(fleet, &what, &mut |step| {
                        // Nobody listens once the window is gone; the work goes on.
                        drop(steps.send(step.to_string()));
                    });
                    match opened {
                        Err(Failure { message, no_sshd: None }) => Err(message),
                        other => Ok(other),
                    }
                })
            }))
        })
    }
}
