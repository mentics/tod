//! What this machine provides: Docker, dev containers, and the programs tod
//! runs (`doc/lifecycle/incidents.md`). When one is down every task that needs
//! it is held on one incident, and tod looks for itself whether it is back: no
//! task is tried and no agent runs. A container that exists and is stopped is
//! started, once; anything else, or a start that did not help, becomes the
//! incident's one request to the user.

use super::{enabled, observe, parked_outcome, parking, write};
use crate::autopilot::Outcome;
use anyhow::{Context as _, Result, bail};
use std::sync::atomic::{AtomicBool, Ordering};
use tod_agent::devcontainer;
use tod_store::fleet::{FleetStore, Workdir};
use tod_store::incident_class::{Down, Kind, Source, classify};
use tod_store::incidents::{self, EnvironmentDue, Op, Verdict};
use uuid::Uuid;

/// The wait `node` ends as when `error` says something this machine provides
/// is down; `None` when it says something else (or incidents are off).
pub fn park(fleet: &FleetStore, node: Uuid, operation: &str, error: &str) -> Result<Option<Outcome>> {
    if !enabled() || classify(Source::Tool, error).kind != Kind::Environment {
        return Ok(None);
    }
    if observe(fleet, node, Source::Tool, operation, error)?.verdict != Verdict::Parked {
        return Ok(None);
    }
    Ok(parking(fleet, node)?.map(|parking| parked_outcome(&parking)))
}

/// This machine, as the check asks it.
pub trait Machine {
    fn docker(&self) -> Result<()>;
    fn running(&self, container: &str) -> Result<bool>;
    fn start(&self, container: &str) -> Result<()>;
    /// Whether a command runs in `container` now.
    fn answers(&self, container: &str) -> Result<()>;
    /// Whether tod would find `program` here, or in `container`.
    fn finds(&self, program: &str, container: Option<&str>) -> Result<bool>;
}

struct Here<'a>(&'a FleetStore);

impl Machine for Here<'_> {
    fn docker(&self) -> Result<()> {
        devcontainer::docker_answers()
    }

    fn running(&self, container: &str) -> Result<bool> {
        devcontainer::is_running(container)
    }

    fn start(&self, container: &str) -> Result<()> {
        devcontainer::start(container)
    }

    fn answers(&self, container: &str) -> Result<()> {
        devcontainer::answers(container)
    }

    fn finds(&self, program: &str, container: Option<&str>) -> Result<bool> {
        match (program, container) {
            ("treehouse", None) => {
                let settings = tod_store::settings::TodSettings::load_from_path(&tod_store::paths::TodPaths::at(self.0.paths().root()).settings_path())
                    .context("reading the settings for Treehouse's path")?;
                Ok(tod_store::fleet::treehouse::treehouse_available(&settings))
            }
            (program, Some(container)) => {
                let there = Workdir::Container { container: container.into(), path: "/".into() };
                Ok(there.find_remote_program(program)?.is_some())
            }
            (program, None) => bail!("tod does not know how to look for {program}"),
        }
    }
}

/// Looks at every `environment` incident that is due. Runs Docker, so never on
/// the store's writer or a thread anything waits on; a call while another
/// looks does nothing.
pub fn recover(fleet: &FleetStore) -> Result<()> {
    static LOOKING: AtomicBool = AtomicBool::new(false);
    if !enabled() || LOOKING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let looked = recover_on(fleet, &Here(fleet), super::now_ms());
    LOOKING.store(false, Ordering::SeqCst);
    looked
}

pub(crate) fn recover_on(fleet: &FleetStore, machine: &dyn Machine, now: i64) -> Result<()> {
    for due in fleet.read(|conn| incidents::environment_due(conn, now))? {
        let incident = due.incident.id;
        match look(fleet, machine, &due, now) {
            Ok(()) => {
                tracing::info!(%incident, "{}: it works again", due.incident.summary);
                write(fleet, Op::Recovered { incident, now })?;
            }
            Err(err) => {
                tracing::info!(%incident, "{}: {err:#}", due.incident.summary);
                write(fleet, Op::StillDown { incident, now })?;
            }
        }
    }
    Ok(())
}

/// `Ok` when what the incident is about works; the error is why not.
fn look(fleet: &FleetStore, machine: &dyn Machine, due: &EnvironmentDue, now: i64) -> Result<()> {
    if due.flapping {
        bail!("it looked fine and failed again several times in the last hour");
    }
    match Down::of_signature(&due.incident.signature).context("the incident names nothing tod can look at")? {
        Down::Docker | Down::NoAnswer(None) => machine.docker(),
        // One stopped meanwhile answers with an error that is not silence: the
        // task then runs into that, and it is held on its own incident.
        Down::NoAnswer(Some(name)) => {
            if !machine.running(&name)? {
                return Ok(());
            }
            machine.answers(&name)
        }
        Down::Container(name) => {
            if machine.running(&name)? {
                return Ok(());
            }
            if !due.may_start {
                bail!("dev container {name} is stopped, and tod started it already");
            }
            // Recorded before it is tried, so a daemon cut off here does not try twice.
            write(fleet, Op::StartTried { incident: due.incident.id, now })?;
            machine.start(&name)?;
            if !machine.running(&name)? {
                bail!("dev container {name} stopped again right after tod started it");
            }
            Ok(())
        }
        Down::Program { program, container } => {
            if !machine.finds(&program, container.as_deref())? {
                bail!("{program} is still not found");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
