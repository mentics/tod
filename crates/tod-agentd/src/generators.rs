//! The daemon's wiring of generated lists (`tod_core::generator_refresh`): it
//! runs their refreshes, closes the ones its last run left unfinished, and
//! starts again the ones that lacked a key when the key is supplied.

use std::sync::Arc;
use tod_agentd_client::Response;
use tod_core::generator_refresh::Refreshes;
use tod_store::fleet::FleetStore;
use uuid::Uuid;

/// Call it before any client can connect: a refresh recorded as running now is
/// the last daemon's.
pub fn start(store: &Arc<FleetStore>) -> Refreshes {
    if let Err(error) = tod_core::generator::clear_interrupted_refreshes(store) {
        tracing::error!("closing the list refreshes the last daemon left unfinished failed: {error}");
    }
    let refreshes = Refreshes::new(store.clone());
    let (watched, mut changes) = (refreshes.clone(), store.subscribe_changes());
    let spawned = std::thread::Builder::new().name("tod-agentd-generators".into()).spawn(move || {
        use tokio::sync::broadcast::error::RecvError;
        while !matches!(changes.blocking_recv(), Err(RecvError::Closed)) {
            watched.retry_blocked();
        }
    });
    if let Err(error) = spawned {
        tracing::error!("lists that lack a Linear key will not refresh by themselves once it is supplied: {error}");
    }
    refreshes
}

pub fn refresh(refreshes: &Refreshes, node: Uuid) -> Response {
    match refreshes.start(node) {
        Ok(started) => Response::value(started.into()),
        Err(error) => Response::err(error),
    }
}
