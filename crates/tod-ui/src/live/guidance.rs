//! The data root's side of a task's guidance (`tod_core::guidance_view`), off
//! the UI thread.

use super::{Backend, refuse_write};
use crate::collection::{
    draft::joined,
    guidance::{Act, Ops},
};
use std::rc::Rc;
use tod_core::guidance_view;

impl Backend {
    pub fn guidance_ops(&self) -> Ops {
        let (load, act) = (self.clone(), self.clone());
        Ops {
            load: Rc::new(move |node| {
                let access = load.fleet_access();
                joined(load.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| {
                        guidance_view::load(fleet, node).map_err(|error| format!("Could not read this task's guidance: {error:#}"))
                    })
                }))
            }),
            act: Rc::new(move |node, what| {
                if let Err(error) = refuse_write("Changing the guidance") {
                    return Box::pin(async move { Err(error) });
                }
                let access = act.fleet_access();
                joined(act.runtime.spawn_blocking(move || {
                    access.run(|fleet, _| match &what {
                        Act::Add { kind, item } => {
                            guidance_view::add(fleet, node, kind, item).map_err(|error| format!("Could not add {kind} {item}: {error:#}"))
                        }
                        Act::Remove { kind, item } => guidance_view::remove(fleet, node, kind, item)
                            .map_err(|error| format!("Could not remove {kind} {item}: {error:#}")),
                    })
                }))
            }),
        }
    }
}
