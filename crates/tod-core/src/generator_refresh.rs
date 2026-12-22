//! Refreshing generated lists in the background: the host `tod-agentd` runs
//! them in ([`Refreshes`]), so a refresh goes on after the window closes, and
//! how a window asks for one ([`request`]). The fetch and what it changes are
//! [`crate::generator`]'s.
//!
//! A refresh starts when the user asks, when a save changed the settings, and
//! when the Linear key a blocked one was missing is supplied. Nothing
//! refreshes on a timer.

use crate::generator::{RefreshError, mark_refresh_started, record_unfinished, refresh_generator};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use tod_agentd_client::remote::DaemonWriter;
use tod_store::fleet::FleetStore;
use tod_store::outline::repos::GeneratorRepo;
use uuid::Uuid;

type Work = dyn Fn(&FleetStore, Uuid) -> Result<(), RefreshError> + Send + Sync;

#[derive(Default)]
struct State {
    running: HashSet<Uuid>,
    /// Lists whose last refresh here lacked a credential.
    blocked: HashSet<Uuid>,
    quitting: bool,
}

struct Inner {
    fleet: Arc<FleetStore>,
    work: Box<Work>,
    state: Mutex<State>,
    ended: Condvar,
}

/// The refreshes this process runs, one at a time per list.
#[derive(Clone)]
pub struct Refreshes(Arc<Inner>);

/// What a refresh fetches: the source and its settings.
fn settings(fleet: &FleetStore, node: Uuid) -> Result<Option<(String, String)>, String> {
    let config = fleet
        .read(|conn| GeneratorRepo::new(conn).get_config(node))
        .map_err(|error| format!("Could not read the list's settings: {error:#}"))?;
    Ok(config.map(|config| (config.data_source_type, config.config_json)))
}

impl Refreshes {
    pub fn new(fleet: Arc<FleetStore>) -> Self {
        Self::with_work(fleet, |fleet, node| refresh_generator(fleet, node).map(drop))
    }

    /// With the refresh itself supplied, for tests.
    pub fn with_work(
        fleet: Arc<FleetStore>,
        work: impl Fn(&FleetStore, Uuid) -> Result<(), RefreshError> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Inner { fleet, work: Box::new(work), state: Mutex::default(), ended: Condvar::new() }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start refreshing `node` and return once its status says so. `false` when
    /// it is being refreshed already: that one takes in settings saved meanwhile.
    pub fn start(&self, node: Uuid) -> Result<bool, String> {
        if settings(&self.0.fleet, node)?.is_none() {
            return Err("This list has no source yet. Choose one in Setup.".into());
        }
        {
            let mut state = self.state();
            if state.quitting {
                return Err("tod-agentd is stopping, so the list was not refreshed. Try again.".into());
            }
            if !state.running.insert(node) {
                return Ok(false);
            }
            state.blocked.remove(&node);
        }
        let me = self.clone();
        let started = mark_refresh_started(&self.0.fleet, node).and_then(|()| {
            std::thread::Builder::new()
                .name("tod-generator-refresh".into())
                .spawn(move || me.run(node))
                .map(drop)
                .map_err(|error| {
                    let error = format!("Could not start the refresh: {error}");
                    self.record(node, &error);
                    error
                })
        });
        if let Err(error) = started {
            self.end(&mut self.state(), node);
            return Err(error);
        }
        Ok(true)
    }

    fn end(&self, state: &mut State, node: Uuid) {
        state.running.remove(&node);
        self.0.ended.notify_all();
    }

    fn record(&self, node: Uuid, error: &str) {
        if let Err(problem) = record_unfinished(&self.0.fleet, node, error) {
            tracing::error!(%node, "could not record that the refresh failed ({error}): {problem}");
        }
    }

    fn run(&self, node: Uuid) {
        loop {
            let before = settings(&self.0.fleet, node);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.0.work)(&self.0.fleet, node)));
            let missing_key = matches!(&result, Ok(Err(RefreshError::MissingCredentials(_))));
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.record(node, &error.to_string()),
                Err(_) => self.record(node, "The refresh stopped unexpectedly. The log of tod-agentd has the details."),
            }
            // Under the lock, so a save's request either finds this refresh still
            // running (and its settings are seen here) or starts its own.
            let mut state = self.state();
            let again = !state.quitting
                && match (before, settings(&self.0.fleet, node)) {
                    (Ok(before), Ok(Some(now))) => before.as_ref() != Some(&now),
                    (Ok(_), Ok(None)) => false,
                    (Err(error), _) | (_, Err(error)) => {
                        tracing::error!(%node, "could not check whether the list's settings changed during its refresh: {error}");
                        false
                    }
                };
            if !again {
                if missing_key {
                    state.blocked.insert(node);
                }
                return self.end(&mut state, node);
            }
            drop(state);
            if let Err(error) = mark_refresh_started(&self.0.fleet, node) {
                tracing::error!(%node, "could not refresh the list with its new settings: {error}");
                return self.end(&mut self.state(), node);
            }
        }
    }

    /// Whether any refresh is running.
    pub fn has_work(&self) -> bool {
        !self.state().running.is_empty()
    }

    /// Start the refreshes that were blocked on a missing credential which can
    /// be read now. Call it when the store changed.
    pub fn retry_blocked(&self) {
        let blocked: Vec<Uuid> = self.state().blocked.iter().copied().collect();
        for node in blocked {
            let result = match crate::generator::credentials_missing(&self.0.fleet, node) {
                Ok(true) => continue,
                // The list or its source is gone: `start` says so and forgets it.
                Ok(false) => self.start(node).map(drop),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                self.state().blocked.remove(&node);
                tracing::warn!(%node, "a refresh that waited for a credential was not started: {error}");
            }
        }
    }

    /// Refuse new refreshes and wait up to `patience` for the ones running. One
    /// still running then is closed as interrupted when the next process starts.
    pub fn drain(&self, patience: Duration) {
        let mut state = self.state();
        state.quitting = true;
        let (state, _) = self
            .0
            .ended
            .wait_timeout_while(state, patience, |state| !state.running.is_empty())
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for node in &state.running {
            tracing::warn!(%node, "stopping while a generated list is still refreshing");
        }
    }
}

/// Ask the daemon of the data root at `root` to refresh the list `node` is, or
/// is in. It answers with the list as soon as the refresh has started; how it
/// goes is kept with the list.
pub fn request(fleet: &FleetStore, root: &Path, node: Uuid) -> Result<Uuid, String> {
    let list = crate::generated_list::of(fleet, node)?;
    DaemonWriter::new(root, None).generator_refresh(list).map_err(|error| format!("Could not refresh the list: {error:#}"))?;
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::{DATA_SOURCE_MOCK, clear_interrupted_refreshes, save_generator_config};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;
    use tod_store::outline::{Capability, CreatePosition, OutlineMutation, repos::GeneratorConfig};

    fn store() -> (Arc<FleetStore>, Uuid) {
        let root = tod_test_util::scratch_dir("tod-generator-refresh");
        std::fs::create_dir_all(&root).unwrap();
        let fleet = Arc::new(FleetStore::open(&root).unwrap());
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "l".into(), title: "L".into() }).unwrap();
        fleet.writer().flush().unwrap();
        let node = Uuid::new_v4();
        for mutation in [
            OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id: fleet.list_outline_lists().unwrap()[0].id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Generated".into(),
            },
            OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Generator] },
        ] {
            fleet.enqueue_outline(mutation).unwrap();
        }
        fleet.writer().flush().unwrap();
        (fleet, node)
    }

    fn config(fleet: &FleetStore, node: Uuid) -> GeneratorConfig {
        fleet.get_generator_config(node).unwrap().unwrap()
    }

    fn wait(refreshes: &Refreshes) {
        let until = Instant::now() + Duration::from_secs(20);
        while refreshes.has_work() {
            assert!(Instant::now() < until, "the refresh did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_refresh_runs_in_the_background_and_a_save_during_it_is_taken_in() {
        let (fleet, node) = store();
        let runs = Arc::new(AtomicUsize::new(0));
        let (go, gate) = mpsc::channel::<()>();
        let (counted, gate) = (runs.clone(), Mutex::new(gate));
        let refreshes = Refreshes::with_work(fleet.clone(), move |fleet, node| {
            counted.fetch_add(1, Ordering::SeqCst);
            gate.lock().unwrap().recv().unwrap();
            refresh_generator(fleet, node).map(drop)
        });
        assert!(refreshes.start(node).unwrap_err().contains("no source"));
        save_generator_config(&fleet, node, DATA_SOURCE_MOCK, r#"{"query":"a"}"#).unwrap();

        assert!(refreshes.start(node).unwrap());
        // It has only started, and the row says so already.
        assert_eq!(config(&fleet, node).last_refresh_status.as_deref(), Some("in_progress"));
        assert!(!refreshes.start(node).unwrap(), "one at a time");
        save_generator_config(&fleet, node, DATA_SOURCE_MOCK, r#"{"query":"b"}"#).unwrap();
        assert!(!refreshes.start(node).unwrap());
        go.send(()).unwrap();
        go.send(()).unwrap();
        wait(&refreshes);
        assert_eq!(runs.load(Ordering::SeqCst), 2, "again for the settings saved meanwhile, and only once");
        assert_eq!(config(&fleet, node).last_refresh_status.as_deref(), Some("success"));
    }

    #[test]
    fn a_failure_or_a_panic_is_on_the_list_and_the_next_one_runs() {
        let (fleet, node) = store();
        save_generator_config(&fleet, node, DATA_SOURCE_MOCK, "{}").unwrap();
        let runs = AtomicUsize::new(0);
        let refreshes = Refreshes::with_work(fleet.clone(), move |fleet, node| match runs.fetch_add(1, Ordering::SeqCst) {
            0 => Err(RefreshError::Other("no route to Linear".into())),
            1 => panic!("boom"),
            _ => refresh_generator(fleet, node).map(drop),
        });
        for (status, error) in [("error", Some("no route to Linear")), ("error", Some("stopped unexpectedly")), ("success", None)] {
            assert!(refreshes.start(node).unwrap());
            wait(&refreshes);
            let now = config(&fleet, node);
            assert_eq!(now.last_refresh_status.as_deref(), Some(status));
            match error {
                Some(error) => assert!(now.last_refresh_error.unwrap().contains(error)),
                None => assert_eq!(now.last_refresh_error, None),
            }
        }
    }

    #[test]
    fn a_refresh_that_lacked_the_key_starts_once_it_is_supplied() {
        let (fleet, node) = store();
        save_generator_config(&fleet, node, crate::generator::DATA_SOURCE_LINEAR, "{}").unwrap();
        let refreshes = Refreshes::with_work(fleet.clone(), |fleet, node| {
            // As `refresh_generator`, without reaching Linear.
            if crate::generator::credentials_missing(fleet, node).unwrap() { refresh_generator(fleet, node).map(drop) } else { Err("reached".to_string().into()) }
        });
        refreshes.start(node).unwrap();
        wait(&refreshes);
        assert!(config(&fleet, node).last_refresh_error.unwrap().starts_with("missing credentials"));
        refreshes.retry_blocked();
        assert!(!refreshes.has_work(), "still no key");
        tod_store::environment::store_linear_api_key(&fleet, fleet.paths().root(), node, "k").unwrap();
        refreshes.retry_blocked();
        wait(&refreshes);
        assert_eq!(config(&fleet, node).last_refresh_error.as_deref(), Some("reached"));
    }

    #[test]
    fn stopping_waits_for_a_refresh_and_leaves_a_stuck_one_for_the_next_start() {
        let (fleet, node) = store();
        save_generator_config(&fleet, node, DATA_SOURCE_MOCK, "{}").unwrap();
        let (hold, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let refreshes = Refreshes::with_work(fleet.clone(), move |_, _| {
            // Ends when the test drops `hold`.
            assert!(held.lock().unwrap().recv().is_err());
            Ok(())
        });
        refreshes.start(node).unwrap();
        refreshes.drain(Duration::from_millis(30));
        assert!(refreshes.has_work());
        assert!(refreshes.start(node).unwrap_err().contains("stopping"));
        assert_eq!(clear_interrupted_refreshes(&fleet).unwrap(), 1);
        assert!(config(&fleet, node).last_refresh_error.unwrap().contains("interrupted"));
        drop(hold);
        refreshes.drain(Duration::from_secs(20));
        assert!(!refreshes.has_work());
    }

    /// A Linear on this machine: it answers `answers` in turn, then the last one again.
    fn fake_linear(answers: Vec<(u16, String)>) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut next = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut request, mut chunk) = (Vec::new(), [0; 4096]);
                let body = loop {
                    let read = stream.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|line| line.to_lowercase().strip_prefix("content-length: ").map(|n| n.parse::<usize>().unwrap()));
                    if body.len() >= length.unwrap() {
                        break body.to_string();
                    }
                };
                let (status, answer) = if body.contains("issues(") {
                    let answer = answers[next.min(answers.len() - 1)].clone();
                    next += 1;
                    answer
                } else {
                    (200, r#"{"data":{"organization":{"urlKey":"fake"},"viewer":{"organization":{"urlKey":"fake"}}}}"#.to_string())
                };
                write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).unwrap();
            }
        });
        url
    }

    fn issues(titles: &[(&str, &str)]) -> String {
        let nodes: Vec<_> = titles.iter().map(|(id, title)| serde_json::json!({ "identifier": id, "title": title, "labels": { "nodes": [] } })).collect();
        serde_json::json!({ "data": { "issues": { "nodes": nodes, "pageInfo": { "hasNextPage": false, "endCursor": null } } } }).to_string()
    }

    #[test]
    fn a_list_is_filled_from_linear_and_a_failure_keeps_its_items() {
        let url = fake_linear(vec![
            (200, issues(&[("ENG-1", "One"), ("ENG-2", "Two")])),
            (500, "{}".into()),
            (200, issues(&[("ENG-2", "Two, renamed")])),
        ]);
        // Nextest runs each test in a process of its own, and no other test here reaches Linear.
        unsafe { std::env::set_var("TOD_TEST_LINEAR_URL", url) };
        let (fleet, node) = store();
        tod_store::environment::store_linear_api_key(&fleet, fleet.paths().root(), node, "k").unwrap();
        save_generator_config(&fleet, node, crate::generator::DATA_SOURCE_LINEAR, "{}").unwrap();
        let refreshes = Refreshes::new(fleet.clone());
        let titles = || {
            fleet
                .read(|conn| {
                    let mut titles = Vec::new();
                    for id in GeneratorRepo::new(conn).managed_descendants(node)? {
                        titles.push(tod_store::outline::repos::NodeRepo::new(conn).get(id)?.unwrap().title);
                    }
                    titles.sort();
                    Ok(titles)
                })
                .unwrap()
        };
        let refresh = || {
            assert!(refreshes.start(node).unwrap());
            wait(&refreshes);
            crate::generated_list::load(&fleet, node).unwrap().unwrap()
        };
        assert_eq!(refresh().failure(None), None);
        assert_eq!(titles(), ["One", "Two"]);
        let failure = refresh().failure(None).unwrap();
        assert!(failure.contains("500"), "{failure}");
        assert_eq!(titles(), ["One", "Two"], "a failed refresh removes nothing");
        assert_eq!(refresh().words(None), "1 item from Linear Tickets · refreshed");
        assert_eq!(titles(), ["Two, renamed"]);
    }
}
