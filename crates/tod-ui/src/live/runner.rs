//! The data root's side of a task's runner actions: reading what is offered,
//! what a choice would do, and doing it (`tod_core::runner_actions`). Migrate,
//! reset and delete take minutes, so nothing here holds the store's opening
//! lock while it works.

use super::{Backend, refuse_write};
use crate::collection::runner::Progress;
use tod_core::runner_actions::{self, Act, Board, Confirm};
use tod_core::runner_operator::{Verb, Who};
use tokio::task::JoinHandle;
use uuid::Uuid;

impl Backend {
    pub fn runner_board(&self, node: Uuid) -> JoinHandle<Result<Board, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            access.with_daemon(|| {
                let session = access.shared().map_err(|e| format!("Could not read this task's runner. {e}"))?;
                runner_actions::board(&session.ctx(), node).map_err(|e| format!("Could not read this task's runner. {e:#}"))
            })
        })
    }

    pub fn runner_confirm(&self, node: Uuid, verb: Verb, location: Option<String>) -> JoinHandle<Result<Confirm, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            refuse_write("The runner change")?;
            access.with_daemon(|| {
                let session = access.shared().map_err(|e| e.to_string())?;
                runner_actions::confirm(&session.ctx(), node, verb, location.as_deref()).map_err(|e| format!("{e:#}"))
            })
        })
    }

    pub fn runner_act(&self, node: Uuid, act: Act, progress: Progress) -> JoinHandle<Result<String, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            refuse_write("The runner change")?;
            access.with_daemon(|| {
                let session = access.shared().map_err(|e| e.to_string())?;
                // Nobody listens once the window has closed; the work goes on.
                let mut say = |text: &str| drop(progress.send(text.to_string()));
                let done = runner_actions::act(&session.ctx(), node, &act, &Who::Operator, &mut say).map_err(|e| format!("{e:#}"))?;
                if done.failed { Err(done.message) } else { Ok(done.message) }
            })
        })
    }
}
