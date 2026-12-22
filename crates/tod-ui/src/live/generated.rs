//! The data root's side of a generated list (`tod_core::generated_list`,
//! `tod_core::generator_refresh`), off the UI thread.

use std::rc::Rc;

use tod_core::{generated_list, generator_refresh};
use tod_store::outline::{DisplayTitle, repos::NodeRepo};

use super::{Backend, refuse_write};
use crate::collection::{draft::joined, generated::Ops};

impl Backend {
    /// How the app shows a generated list and has it refreshed.
    pub fn generated_ops(&self) -> Ops {
        let (load, refresh) = (self.clone(), self.clone());
        Ops {
            load: Rc::new(move |node| {
                let access = load.fleet_access();
                joined(load.runtime.spawn_blocking(move || access.run(|fleet, _| generated_list::shown(fleet, node))))
            }),
            refresh: Rc::new(move |node| {
                if let Err(error) = refuse_write("Refreshing the list") {
                    return Box::pin(async move { Err(error) });
                }
                let access = refresh.fleet_access();
                joined(refresh.runtime.spawn_blocking(move || {
                    access.run(|fleet, root| {
                        let list = generator_refresh::request(fleet, root, node)?;
                        let list = fleet
                            .read(|conn| NodeRepo::new(conn).get(list))
                            .map_err(|error| format!("The refresh started, but its list could not be read: {error:#}"))?;
                        Ok(format!("Refreshing {}", list.map_or("the list".into(), |list| list.display_title())))
                    })
                }))
            }),
        }
    }
}
