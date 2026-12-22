//! The data root's side of the open incidents (`tod_core::incident::board`),
//! off the UI thread.

use std::rc::Rc;

use tod_core::incident::board;

use super::{Backend, refuse_write};
use crate::collection::{draft::joined, incidents::Ops};

impl Backend {
    /// How the status bar, the Incidents panel and the inspector read and
    /// dismiss incidents.
    pub fn incident_ops(&self) -> Ops {
        let (load, dismiss) = (self.clone(), self.clone());
        Ops {
            load: Rc::new(move || {
                let access = load.fleet_access();
                joined(load.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| {
                        fleet.read(board::open).map_err(|error| format!("Could not read the incidents. {error:#}"))
                    })
                }))
            }),
            dismiss: Rc::new(move |id| {
                if let Err(error) = refuse_write("Dismissing the incident") {
                    return Box::pin(async move { Err(error) });
                }
                let access = dismiss.fleet_access();
                joined(dismiss.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| {
                        board::dismiss(fleet, id).map_err(|error| format!("Could not dismiss the incident. {error:#}"))
                    })
                }))
            }),
        }
    }
}
