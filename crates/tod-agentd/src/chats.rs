//! The daemon's wiring of the chat host (`tod_core::chat::host`): it runs the
//! chats of this data root on the daemon's own agent and store, and streams
//! each one's turn to whoever is subscribed.

use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use tod_agent::SharedAgent;
use tod_agentd_client::{Event, Response};
use tod_core::chat::host::ChatHost;
use tod_core::conversation::ConversationConfig;
use tod_store::chats::Live;
use tod_store::fleet::FleetStore;

pub fn start(store: &Arc<FleetStore>, agent: &SharedAgent, data_root: &Path) -> ChatHost {
    let root = data_root.to_path_buf();
    let host = ChatHost::new(store.clone(), agent.clone(), move || ConversationConfig::for_data_root(&root));
    if let Err(error) = host.recover() {
        tracing::error!("closing the chats the last daemon left waiting failed: {error:#}");
    }
    let (imported, problems) = tod_core::chat::import::run(store);
    if imported > 0 {
        tracing::info!("brought {imported} chats kept in files into the store");
    }
    for problem in problems {
        tracing::error!("a saved chat was not brought into the store: {problem}");
    }
    if let Err(error) = host.resume_queues() {
        tracing::error!("going on with the messages the last daemon left queued failed: {error:#}");
    }
    host
}

pub fn answer(result: anyhow::Result<()>) -> Response {
    match result {
        Ok(()) => Response::ok(),
        Err(error) => Response::err(format!("{error:#}")),
    }
}

/// Write every change of a chat to `out` until the client goes away.
pub fn feed(changes: mpsc::Receiver<Live>, out: Arc<Mutex<TcpStream>>) {
    let spawned = std::thread::Builder::new().name("tod-agentd-chat-feed".into()).spawn(move || {
        while let Ok(live) = changes.recv() {
            if crate::server::send(&mut *out.lock().expect("feed stream"), &Event::Chat { live }).is_err() {
                return;
            }
        }
    });
    if let Err(error) = spawned {
        tracing::error!("could not start a chat feed: {error}");
    }
}
