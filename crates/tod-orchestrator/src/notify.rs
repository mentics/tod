//! Telling the app (and the phone) that a user's data changed.
//!
//! The pub/sub service is **ntfy** (`https://ntfy.sh` unless
//! [`NTFY_URL_ENV`] names another server; `off` turns publishing off). Each
//! user has two unguessable topics derived from a random secret made once
//! and kept in `<root>/notify.json`:
//!
//! - `<topic>`: "changed", at most one per [`MIN_INTERVAL`] per user, trailing
//!   edge included (the last change is always announced). The app subscribes
//!   while open and pulls the feed on each message.
//! - `<topic>-alerts`: "a node needs you", when a new question (pending
//!   decision) or a newly blocked plan step appears. For the phone.
//!
//! Messages carry no data: no task text, no ids, only the kind.
//!
//! Request threads only [`Notifier::poke`]; checking the database and
//! publishing run on the notifier's own thread.

use crate::users::Users;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The ntfy server (default `https://ntfy.sh`; `off` disables publishing).
pub const NTFY_URL_ENV: &str = "TOD_NTFY_URL";
pub const DEFAULT_NTFY_URL: &str = "https://ntfy.sh";
const TOPIC_FILE: &str = "notify.json";
/// At most one "changed" per user per this. ntfy.sh limits publishes per IP
/// address (by default a burst of 60, refilled at one request per 5 seconds:
/// 12 a minute sustained) and every user shares the orchestrator's address.
/// A busy user at this interval sends 2 a minute, so six busy users stay
/// within the sustained rate and the burst absorbs the rest. A change after a
/// quiet spell is still announced at once; only a continuous stream is
/// batched, and the app also pulls on a timer.
pub const MIN_INTERVAL: Duration = Duration::from_secs(30);
/// How long publishing stops after the service refuses (429, but also a 5xx,
/// a timeout or a DNS failure: any failed publish). A rate limit is per IP
/// address, so it stops for every user; the change is not marked announced
/// and is announced again when the pause is over. The app is told (the
/// feed's `notices_degraded_secs`) and pulls on a short timer meanwhile.
pub const RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(60);

/// What a message says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something changed; pull the feed.
    Changed,
    /// A node needs the user (a question, a blocked step).
    NeedsYou,
}

/// Where messages go.
pub trait Sink: Send + Sync {
    fn publish(&self, topic: &str, kind: Kind) -> Result<()>;
}

/// The ntfy HTTP publish API.
pub struct NtfySink {
    server: String,
    agent: Result<ureq::Agent>,
}

/// TLS that trusts the host's certificate store (the image's
/// `ca-certificates`), so a CA chain a server moves to works without a tod
/// release. Loaded with `rustls-native-certs` and handed to `ureq` as its
/// roots: not through `ureq`'s `platform-verifier`, which the one cargo
/// invocation that builds every sandbox binary would turn on for the
/// supervisor and relay too.
pub(crate) fn system_roots() -> Result<ureq::tls::TlsConfig> {
    let loaded = rustls_native_certs::load_native_certs();
    for err in &loaded.errors {
        eprintln!("tod-orchestrator: a system certificate could not be read: {err}");
    }
    if loaded.certs.is_empty() {
        let why = loaded.errors.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("; ");
        anyhow::bail!("this host has no system CA certificates to check HTTPS servers against ({why}); install ca-certificates");
    }
    // Said once per process, so a failing chain can be told from an empty store.
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        eprintln!(
            "tod-orchestrator: trusting {} system CA certificates (SSL_CERT_FILE={}, SSL_CERT_DIR={})",
            loaded.certs.len(),
            std::env::var("SSL_CERT_FILE").unwrap_or_default(),
            std::env::var("SSL_CERT_DIR").unwrap_or_default()
        );
    });
    let roots: Vec<ureq::tls::Certificate<'static>> =
        loaded.certs.iter().map(|der| ureq::tls::Certificate::from_der(der.as_ref()).to_owned()).collect();
    Ok(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::from(roots)).build())
}

impl NtfySink {
    pub fn new(server: impl Into<String>) -> Self {
        // A host with no CA store is reported by every publish, not by a panic here.
        let agent = system_roots().map(|tls| {
            ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).tls_config(tls).build().into()
        });
        Self { server: server.into().trim_end_matches('/').to_string(), agent }
    }
}

impl Sink for NtfySink {
    fn publish(&self, topic: &str, kind: Kind) -> Result<()> {
        let url = format!("{}/{topic}", self.server);
        let agent = self.agent.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let req = agent.post(&url);
        let req = match kind {
            Kind::Changed => req.header("Priority", "min"),
            Kind::NeedsYou => req.header("Title", "tod").header("Priority", "high").header("Tags", "bell"),
        };
        let body = match kind {
            Kind::Changed => "changed",
            Kind::NeedsYou => "A node needs you",
        };
        req.send(body).with_context(|| format!("publish to {}", self.server))?;
        Ok(())
    }
}

/// A sink that drops everything (publishing turned off).
pub struct NoSink;
impl Sink for NoSink {
    fn publish(&self, _: &str, _: Kind) -> Result<()> {
        Ok(())
    }
}

/// The server and topics a user's app subscribes to (`GET /users/<u>/notify`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topics {
    pub server: String,
    pub topic: String,
    pub alerts_topic: String,
}

#[derive(Serialize, Deserialize)]
struct TopicFile {
    secret: String,
}

/// Hex digits of the secret in a topic: 160 bits. ntfy takes topics of at
/// most 64 characters, and the alerts topic adds `-alerts` to `tod-<secret>`.
const SECRET_LEN: usize = 40;

/// The user's topic, made (and saved in `root`) on first use.
pub fn topic(root: &Path) -> Result<String> {
    let path = root.join(TOPIC_FILE);
    if let Some(f) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<TopicFile>(&b).ok()) {
        // A secret saved before the limit was known is longer; ntfy refused
        // it (404), so cutting it breaks no subscription that worked.
        let secret = f.secret.get(..SECRET_LEN).unwrap_or(&f.secret);
        return Ok(format!("tod-{secret}"));
    }
    std::fs::create_dir_all(root)?;
    let full = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let secret = full[..SECRET_LEN].to_string();
    std::fs::write(&path, serde_json::to_vec(&TopicFile { secret: secret.clone() })?)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(format!("tod-{secret}"))
}

pub fn alerts_topic(topic: &str) -> String {
    format!("{topic}-alerts")
}

/// What a user's data looks like to the notifier: the change log's head
/// and what needs the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observed {
    pub last_seq: i64,
    /// Bytes in the user's problem files: a failure was reported for the app.
    pub problems: u64,
    /// Ids of pending decisions and blocked plan steps.
    pub attention: HashSet<Vec<u8>>,
}

/// Reads a user's state and topic (injected in tests).
pub trait Probe: Send + Sync {
    fn observe(&self, user: &str) -> Result<Observed>;
    fn topic(&self, user: &str) -> Result<String>;
    /// Puts a failed announcement where the user's app will find it. The
    /// default drops it (tests).
    fn report_failure(&self, _user: &str, _message: &str) {}
}

/// The real probe: the user's database under `<base>/users/<u>/`.
pub struct StoreProbe(pub Arc<Users>);

impl Probe for StoreProbe {
    fn observe(&self, user: &str) -> Result<Observed> {
        let data = self.0.get(user)?;
        let _ = data.store.flush_on_quit();
        let conn = rusqlite::Connection::open(data.store.paths().db())?;
        conn.busy_timeout(Duration::from_secs(30))?;
        let last_seq = tod_store::sync::last_seq(&conn)?;
        let problems = crate::problems::size(&self.0.root_of(user)?);
        let mut attention = HashSet::new();
        for sql in [
            "SELECT id FROM decisions WHERE status = 'pending'",
            "SELECT id FROM node_plan_steps WHERE status IN ('blocked', 'partial')",
        ] {
            // A table missing from an old database has nothing to report.
            let Ok(mut stmt) = conn.prepare(sql) else { continue };
            let ids = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
            for id in ids {
                attention.insert(id?);
            }
        }
        Ok(Observed { last_seq, problems, attention })
    }

    fn topic(&self, user: &str) -> Result<String> {
        topic(&self.0.root_of(user)?)
    }

    fn report_failure(&self, user: &str, message: &str) {
        match self.0.root_of(user) {
            Ok(root) => crate::problems::report_own(&root, message),
            Err(err) => eprintln!("tod-orchestrator: notify {user}: could not record a problem for the app: {err:#}"),
        }
    }
}

/// The at-most-once-a-second rule, per user, with the time passed in.
#[derive(Debug, Default)]
pub struct Coalescer {
    users: HashMap<String, Slot>,
}

#[derive(Debug, Default)]
struct Slot {
    last_run: Option<Instant>,
    due: Option<Instant>,
}

impl Coalescer {
    /// A change for `user` at `now`: schedules a run now, or one interval
    /// after the last, unless one is already scheduled (which then covers it).
    pub fn poke(&mut self, user: &str, now: Instant) {
        let slot = self.users.entry(user.to_string()).or_default();
        if slot.due.is_none() {
            let earliest = slot.last_run.map_or(now, |t| t + MIN_INTERVAL);
            slot.due = Some(earliest.max(now));
        }
    }

    /// Holds `user`'s run until `until` at the earliest: it is already
    /// scheduled or is now, and publishing is stopped before then.
    pub fn defer(&mut self, user: &str, until: Instant) {
        let slot = self.users.entry(user.to_string()).or_default();
        slot.due = Some(slot.due.map_or(until, |d| d.max(until)));
    }

    /// The earliest scheduled run.
    pub fn next_due(&self) -> Option<Instant> {
        self.users.values().filter_map(|s| s.due).min()
    }

    /// The users due at `now`, marked as run.
    pub fn take_due(&mut self, now: Instant) -> Vec<String> {
        let mut out = Vec::new();
        for (user, slot) in &mut self.users {
            if slot.due.is_some_and(|d| d <= now) {
                slot.due = None;
                slot.last_run = Some(now);
                out.push(user.clone());
            }
        }
        out.sort();
        out
    }
}

/// What was last announced for a user.
#[derive(Default, Clone)]
struct Announced {
    last_seq: Option<i64>,
    problems: Option<u64>,
    attention: Option<HashSet<Vec<u8>>>,
    /// The failure last reported to the app, so a service that keeps
    /// refusing is said once, not once a change (reporting is itself a change).
    failure: Option<String>,
}

/// Decides what to publish for one observation; updates `seen`.
fn decide(seen: &mut Announced, now: Observed) -> (bool, bool) {
    let changed = seen.last_seq.is_none_or(|s| s != now.last_seq) || seen.problems.is_none_or(|p| p != now.problems);
    // The first look at a user sets the baseline: nothing is "new" yet.
    let needs_you = seen.attention.as_ref().is_some_and(|before| now.attention.iter().any(|id| !before.contains(id)));
    seen.last_seq = Some(now.last_seq);
    seen.problems = Some(now.problems);
    seen.attention = Some(now.attention);
    (changed, needs_you)
}

/// The message to tell the app about, if `result` is a failure not already
/// reported; a success clears what was reported, so a later failure is new.
fn failure_to_report(last: &mut Option<String>, result: Result<(), String>) -> Option<String> {
    match result {
        Ok(()) => {
            *last = None;
            None
        }
        Err(message) if last.as_deref() == Some(message.as_str()) => None,
        Err(message) => {
            *last = Some(message.clone());
            Some(format!(
                "could not announce changes to your app ({message}); the announcement is retried, and the app's feed long-poll does not need it"
            ))
        }
    }
}

pub struct Notifier {
    state: Mutex<Coalescer>,
    wake: Condvar,
    probe: Box<dyn Probe>,
    sink: Box<dyn Sink>,
    announced: Mutex<HashMap<String, Announced>>,
    /// Publishing is stopped until then, after a 429.
    degraded_until: Mutex<Option<Instant>>,
}

impl Notifier {
    /// Starts the notifier's thread.
    pub fn start(probe: Box<dyn Probe>, sink: Box<dyn Sink>) -> Arc<Self> {
        let n = Arc::new(Self {
            state: Mutex::new(Coalescer::default()),
            wake: Condvar::new(),
            probe,
            sink,
            announced: Mutex::new(HashMap::new()),
            degraded_until: Mutex::new(None),
        });
        let worker = n.clone();
        std::thread::Builder::new()
            .name("tod-orchestrator-notify".into())
            .spawn(move || worker.run())
            .expect("spawn the notifier thread");
        n
    }

    /// The sink from the environment: ntfy at [`NTFY_URL_ENV`] (else
    /// ntfy.sh), or none when it is `off`.
    /// Publishes only when `TOD_NTFY_URL` is set (and not `off`): what
    /// [`crate::Server::new`] uses, so tests and embedders never reach the
    /// network unasked. The binary uses [`Self::default_sink`].
    pub fn sink_from_env() -> Box<dyn Sink> {
        match std::env::var(NTFY_URL_ENV) {
            Ok(v) if !v.is_empty() => Self::default_sink(),
            _ => Box::new(NoSink),
        }
    }

    /// [`server_from_env`]: `TOD_NTFY_URL`, else ntfy.sh; `off` is none.
    pub fn default_sink() -> Box<dyn Sink> {
        match server_from_env() {
            Some(server) => Box::new(NtfySink::new(server)),
            None => Box::new(NoSink),
        }
    }

    /// How much longer publishing is stopped for, after a 429; `None` when it is not.
    pub fn degraded_for(&self) -> Option<Duration> {
        let until = (*self.degraded_until.lock().unwrap_or_else(|e| e.into_inner()))?;
        let left = until.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left)
    }

    /// A change may have been committed for `user`. Never blocks on I/O.
    pub fn poke(&self, user: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).poke(user, Instant::now());
        self.wake.notify_one();
    }

    fn run(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            let due = state.take_due(now);
            if !due.is_empty() {
                drop(state);
                for user in due {
                    self.announce(&user);
                }
                state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            state = match state.next_due() {
                Some(t) => self.wake.wait_timeout(state, t.saturating_duration_since(now)).unwrap_or_else(|e| e.into_inner()).0,
                None => self.wake.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }

    fn announce(&self, user: &str) {
        let result = self.try_announce(user).map_err(|err| format!("{err:#}"));
        if let Err(message) = &result {
            eprintln!("tod-orchestrator: notify {user}: {message}");
        }
        let report = {
            let mut announced = self.announced.lock().unwrap_or_else(|e| e.into_inner());
            failure_to_report(&mut announced.entry(user.to_string()).or_default().failure, result)
        };
        if let Some(message) = report {
            self.probe.report_failure(user, &message);
        }
    }

    fn try_announce(&self, user: &str) -> Result<()> {
        // Stopped after a 429: nothing is looked at or consumed, and the run
        // comes again when publishing resumes, so the change is still announced.
        if let Some(left) = self.degraded_for() {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).defer(user, Instant::now() + left);
            return Ok(());
        }
        let observed = self.probe.observe(user)?;
        let (before, changed, needs_you) = {
            let mut announced = self.announced.lock().unwrap_or_else(|e| e.into_inner());
            let seen = announced.entry(user.to_string()).or_default();
            let before = seen.clone();
            let (changed, needs_you) = decide(seen, observed);
            (before, changed, needs_you)
        };
        if !changed && !needs_you {
            return Ok(());
        }
        let published = (|| {
            let topic = self.probe.topic(user)?;
            if changed {
                self.sink.publish(&topic, Kind::Changed)?;
            }
            if needs_you {
                self.sink.publish(&alerts_topic(&topic), Kind::NeedsYou)?;
            }
            Ok(())
        })();
        if published.is_err() {
            // Any failed publish (not only a 429): stop publishing for a
            // while, tell the app through the feed, and announce again when
            // it is over: what was not announced is not marked as announced.
            let until = Instant::now() + RATE_LIMIT_BACKOFF;
            *self.degraded_until.lock().unwrap_or_else(|e| e.into_inner()) = Some(until);
            let mut announced = self.announced.lock().unwrap_or_else(|e| e.into_inner());
            let seen = announced.entry(user.to_string()).or_default();
            seen.last_seq = None;
            seen.attention = before.attention;
            seen.problems = None;
            drop(announced);
            self.state.lock().unwrap_or_else(|e| e.into_inner()).defer(user, until);
            self.wake.notify_one();
        }
        published
    }
}

/// The ntfy server, or `None` when publishing is off.
pub fn server_from_env() -> Option<String> {
    let url = std::env::var(NTFY_URL_ENV).unwrap_or_else(|_| DEFAULT_NTFY_URL.into());
    (!url.is_empty() && url != "off").then(|| url.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_poke_runs_now_then_one_per_interval_with_a_trailing_run() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.poke("a", t0);
        assert_eq!(c.take_due(t0), vec!["a"]);
        // Three changes within the interval: one run, one interval after the first.
        for ms in [100, 300, 900] {
            c.poke("a", t0 + Duration::from_millis(ms));
        }
        assert_eq!(c.next_due(), Some(t0 + MIN_INTERVAL));
        assert!(c.take_due(t0 + MIN_INTERVAL - Duration::from_millis(50)).is_empty());
        assert_eq!(c.take_due(t0 + MIN_INTERVAL), vec!["a"]);
        assert_eq!(c.next_due(), None);
        // Long after: immediate again.
        let later = t0 + MIN_INTERVAL * 2;
        c.poke("a", later);
        assert_eq!(c.next_due(), Some(later));
    }

    #[test]
    fn users_are_coalesced_separately() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.poke("a", t0);
        c.take_due(t0);
        c.poke("a", t0);
        c.poke("b", t0);
        assert_eq!(c.take_due(t0), vec!["b"]);
        assert_eq!(c.take_due(t0 + MIN_INTERVAL), vec!["a"]);
    }

    #[test]
    fn needs_you_only_for_new_attention_after_the_baseline() {
        let mut seen = Announced::default();
        let obs = |seq, ids: &[u8]| Observed { last_seq: seq, problems: 0, attention: ids.iter().map(|i| vec![*i]).collect() };
        assert_eq!(decide(&mut seen, obs(1, &[1])), (true, false));
        assert_eq!(decide(&mut seen, obs(1, &[1])), (false, false));
        assert_eq!(decide(&mut seen, obs(2, &[1, 2])), (true, true));
        assert_eq!(decide(&mut seen, obs(3, &[2])), (true, false));
    }

    #[test]
    fn a_repeated_failure_is_reported_once_until_a_success() {
        let mut last = None;
        let fail = |m: &str| Err(m.to_string());
        assert!(failure_to_report(&mut last, fail("publish to ntfy: 429")).is_some());
        assert_eq!(failure_to_report(&mut last, fail("publish to ntfy: 429")), None);
        assert!(failure_to_report(&mut last, fail("publish to ntfy: 502")).is_some());
        assert_eq!(failure_to_report(&mut last, Ok(())), None);
        assert!(failure_to_report(&mut last, fail("publish to ntfy: 502")).is_some());
    }

    struct SeqProbe(Mutex<i64>);
    impl Probe for SeqProbe {
        fn observe(&self, _: &str) -> Result<Observed> {
            Ok(Observed { last_seq: *self.0.lock().unwrap(), ..Observed::default() })
        }
        fn topic(&self, _: &str) -> Result<String> {
            Ok("t".into())
        }
    }

    /// Refuses while `refuse` is set (with `status`); counts what it takes.
    struct Flaky {
        status: u16,
        refuse: Arc<Mutex<bool>>,
        taken: Arc<Mutex<u32>>,
    }
    impl Sink for Flaky {
        fn publish(&self, _: &str, _: Kind) -> Result<()> {
            if *self.refuse.lock().unwrap() {
                return Err(anyhow::Error::new(ureq::Error::StatusCode(self.status)).context("publish to ntfy"));
            }
            *self.taken.lock().unwrap() += 1;
            Ok(())
        }
    }

    #[test]
    fn a_429_stops_publishing_and_the_change_is_announced_when_it_is_over() {
        let refuse = Arc::new(Mutex::new(true));
        let taken = Arc::new(Mutex::new(0));
        let n = Notifier::start(
            Box::new(SeqProbe(Mutex::new(1))),
            Box::new(Flaky { status: 429, refuse: refuse.clone(), taken: taken.clone() }),
        );
        assert!(n.degraded_for().is_none());
        assert!(n.try_announce("u").is_err());
        assert!(n.degraded_for().is_some_and(|d| d <= RATE_LIMIT_BACKOFF));
        assert!(n.state.lock().unwrap().next_due().is_some(), "a run is held for when it is over");
        // Meanwhile nothing is sent, even once the service would take it.
        *refuse.lock().unwrap() = false;
        assert!(n.try_announce("u").is_ok());
        assert_eq!(*taken.lock().unwrap(), 0);
        // Over: the same change, not yet announced, goes out.
        *n.degraded_until.lock().unwrap() = None;
        assert!(n.try_announce("u").is_ok());
        assert_eq!(*taken.lock().unwrap(), 1);
    }

    #[test]
    fn a_failed_publish_that_is_not_a_429_is_not_marked_announced_and_is_retried() {
        let refuse = Arc::new(Mutex::new(true));
        let taken = Arc::new(Mutex::new(0));
        let n = Notifier::start(
            Box::new(SeqProbe(Mutex::new(1))),
            Box::new(Flaky { status: 502, refuse: refuse.clone(), taken: taken.clone() }),
        );
        assert!(n.try_announce("u").is_err());
        // The feed tells the app to pull, and a retry is held for later.
        assert!(n.degraded_for().is_some());
        assert!(n.state.lock().unwrap().next_due().is_some());
        // Service back, pause over: the same change goes out, not lost.
        *refuse.lock().unwrap() = false;
        *n.degraded_until.lock().unwrap() = None;
        assert!(n.try_announce("u").is_ok());
        assert_eq!(*taken.lock().unwrap(), 1);
        // And it is announced once.
        assert!(n.try_announce("u").is_ok());
        assert_eq!(*taken.lock().unwrap(), 1);
    }

    /// Runs the look at the database itself: the notifier's own next one comes
    /// only after [`MIN_INTERVAL`], so waiting a moment would prove nothing.
    #[test]
    fn a_post_that_commits_nothing_is_not_announced() {
        let base = tod_test_util::scratch_dir(format!("tod-notify-quiet-{}", uuid::Uuid::new_v4()));
        let taken = Arc::new(Mutex::new(0));
        let server = crate::Server::with_sink(
            crate::Config { base: base.clone(), tod_cli: "unused".into(), tod_cli_prefix: Vec::new() },
            Box::new(crate::wakes::RelayPoker::from_env()),
            Box::new(Flaky { status: 429, refuse: Arc::default(), taken: taken.clone() }),
        )
        .unwrap();
        let post = |path: &str, body: Vec<u8>| {
            let response = server.handle(&crate::http::Request {
                method: "POST".into(),
                path: format!("/users/dave/{path}"),
                query: String::new(),
                headers: Default::default(),
                body,
            });
            assert_eq!(response.status, 200, "{path}: {}", String::from_utf8_lossy(&response.body));
        };
        let app = base.join("app");
        drop(tod_store::fleet::FleetStore::open(&app).unwrap());
        let snap = base.join("snap.db");
        tod_store::sync::snapshot(&app.join("tod.db"), &snap).unwrap();
        post("seed", std::fs::read(&snap).unwrap());
        // The first look announces what is there, on the notifier's thread.
        let deadline = Instant::now() + Duration::from_secs(20);
        while *taken.lock().unwrap() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        server.notifier.try_announce("dave").unwrap();
        assert_eq!(*taken.lock().unwrap(), 1, "the seed is announced once");

        post("changes", b"[]".to_vec());
        server.notifier.try_announce("dave").unwrap();
        assert_eq!(*taken.lock().unwrap(), 1, "nothing was committed: no second notice");

        // The same look does announce a commit.
        let task = tod_store::fleet::repos::task::FleetTask::new(uuid::Uuid::new_v4().to_string(), "A", "a");
        let data = server.users().get("dave").unwrap();
        data.store.enqueue(tod_store::fleet::writer::FleetMutation::InsertTask { task }).unwrap();
        data.store.writer().flush().unwrap();
        server.notifier.try_announce("dave").unwrap();
        assert_eq!(*taken.lock().unwrap(), 2, "a commit is announced");
    }

    #[test]
    fn a_deferred_run_waits_for_its_time() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.poke("a", t0);
        c.take_due(t0);
        c.defer("a", t0 + Duration::from_secs(60));
        assert!(c.take_due(t0 + Duration::from_secs(59)).is_empty());
        assert_eq!(c.take_due(t0 + Duration::from_secs(60)), vec!["a"]);
    }

    #[test]
    fn topic_is_made_once_and_kept() {
        let dir = tod_test_util::scratch_dir(format!("tod-notify-topic-{}", uuid::Uuid::new_v4()));
        let a = topic(&dir).unwrap();
        assert_eq!(a, topic(&dir).unwrap());
        assert!(a.len() > 40, "{a}");
        assert!(alerts_topic(&a).len() <= 64, "ntfy takes topics of at most 64 characters: {a}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
