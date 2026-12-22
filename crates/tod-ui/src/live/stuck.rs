//! The data root's side of an agent that is stuck on the user: a credential it
//! asked for, a plan step it handed back. The rules are
//! `tod_core::stuck_request`'s; all of it runs off the UI thread. A
//! credential's value is only passed on, never kept, logged or put in an error.

use std::{collections::HashMap, rc::Rc};

use tod_core::{
    next_actor::{NextActor, NodeStanding},
    stuck_request::{self, Outcome},
};
use tod_store::fleet::FleetStore;
use uuid::Uuid;

use super::{Backend, refuse_write};
use crate::collection::{
    decision::{Brief, Decision, Kind},
    draft::{Pending, joined},
    stuck::{Act, Ops},
};

/// The plan steps waiting on the user, as decisions with the step's id.
pub(super) fn handed_back(
    conn: &tod_store::rusqlite::Connection,
    standings: &HashMap<Uuid, NodeStanding>,
) -> anyhow::Result<Vec<Decision>> {
    let nodes: Vec<Uuid> = standings
        .iter()
        .filter(|(_, standing)| matches!(standing.actor, NextActor::You { .. }))
        .map(|(node, _)| *node)
        .collect();
    let steps = stuck_request::handoffs(conn, &nodes)?;
    Ok(steps
        .into_iter()
        .map(|step| Decision {
            kind: Kind::Step,
            id: step.step.to_string().into(),
            item: step.node.to_string().into(),
            question: step.question.into(),
            brief: Brief {
                effects: step.choices.iter().map(|choice| choice.effect.clone().map(Into::into)).collect(),
                ..Brief::default()
            },
            options: step.choices.into_iter().map(|choice| choice.label.into()).collect(),
            answer: None,
            text: None,
            trying: false,
            corrections: Vec::new(),
        })
        .collect())
}

impl Backend {
    /// Runs `work` on the item `id` names, off the UI thread. `what` starts its error.
    fn stuck_work<T: Send + 'static>(
        &self,
        what: &'static str,
        id: String,
        work: impl Fn(&FleetStore, &std::path::Path, Uuid) -> anyhow::Result<T> + Send + 'static,
    ) -> Pending<T> {
        let access = self.fleet_access();
        joined(self.runtime.spawn_blocking(move || {
            let id: Uuid = id.parse().map_err(|error| format!("{what} {error}"))?;
            access.run(|fleet, root| work(fleet, root, id).map_err(|error| format!("{what} {error:#}")))
        }))
    }

    /// How the cards reach the data root.
    pub fn stuck_ops(&self) -> Ops {
        let (credential, test, act, step, wake) = (self.clone(), self.clone(), self.clone(), self.clone(), self.clone());
        Ops {
            credential: Rc::new(move |id| {
                credential.stuck_work("Could not read the credential.", id, stuck_request::credential)
            }),
            test: Rc::new(move |id, value| {
                test.stuck_work("Could not test the credential.", id, move |fleet, root, id| {
                    stuck_request::test_credential(fleet, root, id, &value)
                })
            }),
            act: Rc::new(move |id, what| {
                // Saving writes the credential store and the sandbox, which the
                // store's own read-only writer does not guard.
                if let Err(error) = refuse_write("Answering the request") {
                    return Box::pin(async move { Err(error) });
                }
                act.stuck_work("Could not answer the request.", id, move |fleet, root, id| -> anyhow::Result<Outcome> {
                    match &what {
                        Act::Save(value) => stuck_request::save_credential(fleet, root, id, value),
                        Act::Retry => stuck_request::retry_credential(fleet, root, id),
                        Act::Recreate => stuck_request::recreate_sandbox(fleet, id),
                        Act::Keep => stuck_request::keep_sandbox(fleet, id),
                        Act::Decline => stuck_request::decline_credential(fleet, id),
                    }
                })
            }),
            step: Rc::new(move |id, label| {
                step.stuck_work("Could not answer the plan step.", id, move |fleet, _, id| {
                    stuck_request::answer_handoff(fleet, id, &label)
                })
            }),
            wake: Rc::new(move |task| {
                wake.stuck_work("The answer is recorded, but the task could not be woken.", task, |fleet, _, node| {
                    stuck_request::wake(fleet, node)
                })
            }),
        }
    }
}
