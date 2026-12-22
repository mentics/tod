//! The outline's edits in the data root (`collection::outline_edit`), each on a
//! blocking worker: some read git, a sandbox or Linear.

use crate::collection::{Job, outline_edit::OutlineStore};
use crate::live::Backend;
use tod_core::outline_edit::{self, Created, Editable, Impact, Place, Step};
use tod_store::fleet::{AffectedLocation, FleetStore};
use uuid::Uuid;

impl Backend {
    fn edit<T: Send + 'static>(
        &self,
        mut work: impl FnMut(&FleetStore) -> anyhow::Result<T> + Send + 'static,
    ) -> Job<T> {
        let access = self.fleet_access();
        let running = self.runtime().spawn_blocking(move || {
            access.run(|fleet, _| work(fleet).map_err(|error| format!("{error:#}")))
        });
        Box::pin(async move { running.await.map_err(|error| format!("The worker failed. {error}"))? })
    }
}

impl OutlineStore for Backend {
    fn read(&self, id: Uuid) -> Job<Editable> {
        self.edit(move |fleet| outline_edit::read(fleet, id))
    }

    fn create(&self, text: String, place: Place, task: bool) -> Job<Created> {
        self.edit(move |fleet| outline_edit::create(fleet, &text, place, task))
    }

    fn rename(&self, id: Uuid, title: String) -> Job<()> {
        self.edit(move |fleet| outline_edit::rename(fleet, id, &title))
    }

    fn describe(&self, id: Uuid, opened: String, body: String) -> Job<()> {
        self.edit(move |fleet| outline_edit::describe(fleet, id, &opened, &body))
    }

    fn move_into(&self, id: Uuid, target: Uuid) -> Job<Vec<AffectedLocation>> {
        self.edit(move |fleet| outline_edit::move_into(fleet, id, target))
    }

    fn copy_into(&self, id: Uuid, target: Uuid) -> Job<Created> {
        self.edit(move |fleet| outline_edit::copy_into(fleet, id, target))
    }

    fn accept(&self, id: Uuid) -> Job<Created> {
        self.edit(move |fleet| outline_edit::accept(fleet, id))
    }

    fn step(&self, id: Uuid, step: Step) -> Job<Vec<AffectedLocation>> {
        self.edit(move |fleet| outline_edit::step(fleet, id, step))
    }

    fn delete_impact(&self, id: Uuid) -> Job<Impact> {
        self.edit(move |fleet| outline_edit::delete_impact(fleet, id))
    }

    fn delete(&self, shown: Impact, progress: tokio::sync::mpsc::UnboundedSender<String>) -> Job<()> {
        self.edit(move |fleet| {
            outline_edit::delete(fleet, &shown, &mut |step| {
                // Nobody listens once the window is gone; the delete goes on.
                drop(progress.send(step.to_string()));
            })
        })
    }
}
