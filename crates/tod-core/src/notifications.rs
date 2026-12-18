//! Telling the user (REQ-NOTIFY-01, `doc/redesign/settings.md`): `tod-agentd`
//! runs [`pass`] on its tick. Deterministic, no model.
//!
//! The user's choices are `tod_store::machine_settings`. Each kind of event
//! is read from facts the store already holds, never derived anew:
//!
//! | kind | the fact |
//! |---|---|
//! | `decision` | a node's [`NextActor::You`] for a request or permission (the run still going) |
//! | `stopped` | `You` for a failure, a stop, or a request whose run also ended |
//! | `review` | `You` with a pull request draft that is ready (`YouReason::DraftReady`) |
//! | `done` | [`NextActor::Done`] |
//! | `incident` | an open incident (once for it, not once per parked task) |
//! | `suggest` | an open suggestion |
//!
//! `reply` (a chat reply ready for a conversation not in front) and `metric`
//! (a view's alert) have no store fact the daemon can read, and are not
//! detected. Delivery here is the desktop's: a kind set to "In tod" belongs
//! to the app's own window and is left alone.
//!
//! Once only: each event has a key (the node and the moment its standing
//! began, an incident's id, a suggestion's id) recorded in
//! `notification_delivered` after it is told. A kind's first look records
//! what already holds as a baseline, told to nobody, so turning a kind on
//! does not announce the past. A matter settled before it is told is simply
//! not detected any more, so it is never told late.
//!
//! Not honored, because the daemon cannot see it: "Only when tod isn't in
//! front" (the app's focus). Quiet hours hold events until they end, then they
//! arrive together; "Wait to group" sends what has waited that long as one.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use tod_store::fleet::FleetStore;
use tod_store::interview::InterviewCommand;
use tod_store::machine_settings::{self, Delivery, KINDS, Notifications, Op};
use uuid::Uuid;

use crate::next_actor::{NextActor, NodeStanding, YouReason};

pub const ACTOR: &str = "notifications:daemon";

/// One thing to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: &'static str,
    /// Stable for the matter; recorded once told.
    pub key: String,
    pub node: Option<Uuid>,
    /// What it is about (a task's title).
    pub subject: String,
    /// What is wanted.
    pub wanted: String,
}

/// What a notification says, as handed to the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
    /// `tod://node/<id>` when the platform can open it on a click.
    pub link: Option<String>,
    pub sound: bool,
}

/// Where a notification goes. Tests use a double.
pub trait Deliver {
    fn deliver(&self, notification: &Notification) -> Result<()>;
}

/// The operating system's own notification. On macOS a click opens the task
/// when `terminal-notifier` is installed (Homebrew); `osascript` otherwise.
pub struct System;

/// `terminal-notifier` on the `PATH`, else where Homebrew puts it (the daemon
/// may run with a short `PATH`).
#[cfg(target_os = "macos")]
fn terminal_notifier() -> Option<std::path::PathBuf> {
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>());
    on_path
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from))
        .map(|dir| dir.join("terminal-notifier"))
        .find(|candidate| candidate.is_file())
}

impl Deliver for System {
    fn deliver(&self, n: &Notification) -> Result<()> {
        #[cfg(target_os = "macos")]
        if let Some(notifier) = terminal_notifier() {
            // terminal-notifier can open the task on a click. Its values are
            // parsed as user defaults, so one starting with `[`, `(`, `{`, `<`,
            // `"` or `-` is read as something else: a leading backslash keeps
            // it plain text.
            let plain = |text: &str| match text.chars().next() {
                Some('[' | '(' | '{' | '<' | '"' | '-' | '\\') => format!("\\{text}"),
                _ => text.to_string(),
            };
            let mut cmd = std::process::Command::new(&notifier);
            cmd.arg("-title").arg(plain(&n.title)).arg("-message").arg(plain(&n.body));
            if let Some(link) = &n.link {
                cmd.arg("-open").arg(link).arg("-group").arg(link);
            }
            if n.sound {
                cmd.arg("-sound").arg("default");
            }
            let out = cmd.output().with_context(|| format!("could not run {} to show a notification", notifier.display()))?;
            if !out.status.success() {
                bail!("terminal-notifier could not show the notification: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        {
            // Without terminal-notifier there is no click action: the body
            // names the task instead.
            // The text goes in as arguments, never into the script, so a task's
            // title cannot be read as AppleScript. `display notification` has
            // no click action.
            let mut script = vec!["on run argv", "display notification (item 1 of argv) with title (item 2 of argv)"];
            if n.sound {
                script[1] = "display notification (item 1 of argv) with title (item 2 of argv) sound name \"default\"";
            }
            script.push("end run");
            let mut cmd = std::process::Command::new("osascript");
            for line in &script {
                cmd.arg("-e").arg(line);
            }
            let out = cmd.arg(&n.body).arg(&n.title).output().context("could not run osascript to show a notification")?;
            if !out.status.success() {
                bail!("osascript could not show the notification: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = n;
            bail!("desktop notifications are only built for macOS; tod cannot show this one on this system")
        }
    }
}

/// Facts the detection reads, gathered by the caller (or a test).
pub struct Facts<'a> {
    pub standings: &'a HashMap<Uuid, NodeStanding>,
    pub titles: &'a HashMap<Uuid, String>,
    /// (id, summary) of open incidents.
    pub incidents: &'a [(Uuid, String)],
    /// (id, node, title) of open suggestions.
    pub suggestions: &'a [(Uuid, Uuid, String)],
}

fn title_of(titles: &HashMap<Uuid, String>, node: Uuid) -> String {
    titles.get(&node).cloned().unwrap_or_else(|| node.to_string())
}

/// Every event that holds now, of every detected kind.
pub fn detect(facts: &Facts<'_>) -> Vec<Event> {
    let mut out = Vec::new();
    for (node, standing) in facts.standings {
        let subject = title_of(facts.titles, *node);
        let mut push = |kind: &'static str, since: i64, wanted: String| {
            out.push(Event { kind, key: format!("{kind}:{node}:{since}"), node: Some(*node), subject: subject.clone(), wanted });
        };
        match &standing.actor {
            NextActor::You { why, since } if standing.deferred.is_none() => match why {
                YouReason::Request { ended: None, count } => {
                    push("decision", *since, if *count > 1 { format!("{count} decisions need you") } else { "A decision needs you".into() })
                }
                YouReason::Permission { ended: None, title } => push("decision", *since, format!("Permission wanted: {title}")),
                YouReason::Request { ended: Some(_), .. } | YouReason::Permission { ended: Some(_), .. } => {
                    push("stopped", *since, "It stopped, and a request is waiting".into())
                }
                YouReason::Failed { error } => push("stopped", *since, format!("It failed: {error}")),
                YouReason::Stopped { reason } => push("stopped", *since, format!("It stopped: {reason}")),
                YouReason::DraftReady { .. } => push("review", *since, "The pull request is ready for a person".into()),
                YouReason::Paused | YouReason::NotStarted => {}
            },
            NextActor::Done => push("done", 0, "It is done".into()),
            _ => {}
        }
    }
    for (id, summary) in facts.incidents {
        out.push(Event { kind: "incident", key: format!("incident:{id}"), node: None, subject: summary.clone(), wanted: "A service or sign-in is down".into() });
    }
    for (id, node, title) in facts.suggestions {
        out.push(Event {
            kind: "suggest",
            key: format!("suggest:{id}"),
            node: Some(*node),
            subject: title_of(facts.titles, *node),
            wanted: format!("tod suggests: {title}"),
        });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// The notification for one event, or a summary of several.
pub fn compose(events: &[&Event], sound: bool) -> Notification {
    match events {
        [one] => Notification {
            title: one.subject.clone(),
            body: one.wanted.clone(),
            link: one.node.map(|n| format!("tod://node/{n}")),
            sound,
        },
        many => {
            let mut lines: Vec<String> = many.iter().take(4).map(|e| format!("{}: {}", e.subject, e.wanted)).collect();
            if many.len() > 4 {
                lines.push(format!("and {} more", many.len() - 4));
            }
            Notification { title: format!("tod: {} things need a look", many.len()), body: lines.join("\n"), link: None, sound }
        }
    }
}

/// Whether `hour` (0 to 23) falls in the quiet hours.
pub fn in_quiet_hours(prefs: &Notifications, hour: u32) -> bool {
    if !prefs.quiet || prefs.quiet_from == prefs.quiet_to {
        return false;
    }
    if prefs.quiet_from < prefs.quiet_to {
        hour >= prefs.quiet_from && hour < prefs.quiet_to
    } else {
        hour >= prefs.quiet_from || hour < prefs.quiet_to
    }
}

/// What the daemon remembers between ticks: when each event was first seen
/// waiting (for grouping). Lost on a restart, which only delays.
#[derive(Default)]
pub struct State {
    first_seen: Mutex<BTreeMap<String, i64>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Keys of events told, in one notification or several.
    pub told: Vec<String>,
    /// Kinds whose baseline was taken this pass.
    pub baselined: Vec<&'static str>,
}

/// Decide and deliver, from the facts and the settings. The store is read and
/// written through `fleet`; `deliver` is the platform.
pub fn pass_with(
    fleet: &FleetStore,
    facts: &Facts<'_>,
    prefs: &Notifications,
    now: i64,
    hour: u32,
    deliver: &dyn Deliver,
    state: &State,
) -> Result<Report> {
    let mut report = Report::default();
    let (told, baselined) = fleet.read(|conn| Ok((machine_settings::delivered_keys(conn)?, machine_settings::baselined_kinds(conn)?)))?;
    let events = detect(facts);

    // First look at a kind: what holds now is the past, not news.
    for kind in KINDS.iter().filter(|k| prefs.delivery(k.key) == Delivery::Desktop && !baselined.contains(k.key)) {
        let keys: Vec<String> = events.iter().filter(|e| e.kind == kind.key).map(|e| e.key.clone()).collect();
        record(fleet, kind.key, keys, "baseline", true, now)?;
        report.baselined.push(kind.key);
    }
    let fresh: Vec<&Event> = events
        .iter()
        .filter(|e| prefs.delivery(e.kind) == Delivery::Desktop && baselined.contains(e.kind) && !told.contains(&e.key))
        .collect();

    let mut first_seen = state.first_seen.lock().expect("notification timers");
    let current: BTreeSet<&str> = fresh.iter().map(|e| e.key.as_str()).collect();
    first_seen.retain(|key, _| current.contains(key.as_str()));
    for event in &fresh {
        first_seen.entry(event.key.clone()).or_insert(now);
    }
    if fresh.is_empty() || in_quiet_hours(prefs, hour) {
        return Ok(report);
    }
    let oldest = fresh.iter().map(|e| first_seen[&e.key]).min().unwrap_or(now);
    if prefs.group_secs > 0 && now - oldest < i64::from(prefs.group_secs) * 1000 {
        return Ok(report);
    }
    deliver.deliver(&compose(&fresh, prefs.sound))?;
    for kind in KINDS.iter().map(|k| k.key) {
        let keys: Vec<String> = fresh.iter().filter(|e| e.kind == kind).map(|e| e.key.clone()).collect();
        record(fleet, kind, keys, "delivered", false, now)?;
    }
    for event in &fresh {
        first_seen.remove(&event.key);
        report.told.push(event.key.clone());
    }
    Ok(report)
}

fn record(fleet: &FleetStore, kind: &str, keys: Vec<String>, outcome: &str, baseline: bool, at: i64) -> Result<()> {
    if keys.is_empty() && !baseline {
        return Ok(());
    }
    fleet.interview(
        ACTOR,
        InterviewCommand::MachineSettings(Op::RecordDelivered { kind: kind.into(), keys, outcome: outcome.into(), baseline, at }),
    )?;
    Ok(())
}

/// The daemon's pass: gather the facts and run [`pass_with`] with the
/// system's notifications.
pub fn pass(fleet: &FleetStore, root: &Path, now: i64, state: &State) -> Result<Report> {
    let prefs = fleet.read(machine_settings::notifications)?;
    if KINDS.iter().all(|k| prefs.delivery(k.key) != Delivery::Desktop) {
        return Ok(Report::default());
    }
    let standings = crate::next_actor::compute(fleet, root)?;
    let (titles, incidents, suggestions) = fleet.read(|conn| {
        let mut titles = HashMap::new();
        let mut stmt = conn.prepare("SELECT id, title FROM nodes")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)))? {
            let (id, title) = row?;
            titles.insert(tod_store::outline::uuid_blob::blob_to_uuid(&id)?, title);
        }
        let incidents = tod_store::incidents::list_open(conn)?.into_iter().map(|i| (i.id, i.summary)).collect::<Vec<_>>();
        let mut suggestions = Vec::new();
        let mut stmt = conn.prepare("SELECT id, node_id, title FROM node_suggestions WHERE status = 'open'")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, String>(2)?)))? {
            let (id, node, title) = row?;
            suggestions.push((tod_store::outline::uuid_blob::blob_to_uuid(&id)?, tod_store::outline::uuid_blob::blob_to_uuid(&node)?, title));
        }
        Ok((titles, incidents, suggestions))
    })?;
    use chrono::Timelike;
    let hour = chrono::Local::now().hour();
    pass_with(fleet, &Facts { standings: &standings, titles: &titles, incidents: &incidents, suggestions: &suggestions }, &prefs, now, hour, &System, state)
}

/// Send one clearly labelled notification now, to see that delivery works.
pub fn send_test(deliver: &dyn Deliver) -> Result<()> {
    deliver.deliver(&Notification { title: "tod test notification".into(), body: "This is a test from tod. Nothing needs you.".into(), link: None, sound: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Spy(RefCell<Vec<Notification>>);
    impl Deliver for Spy {
        fn deliver(&self, n: &Notification) -> Result<()> {
            self.0.borrow_mut().push(n.clone());
            Ok(())
        }
    }
    struct Broken;
    impl Deliver for Broken {
        fn deliver(&self, _: &Notification) -> Result<()> {
            bail!("nowhere to show it")
        }
    }

    fn standing(node: Uuid, actor: NextActor) -> NodeStanding {
        NodeStanding { node_id: node, actor, deferred: None, dependency_detail: None }
    }

    fn you(why: YouReason) -> NextActor {
        NextActor::You { why, since: 5 }
    }

    struct World {
        standings: HashMap<Uuid, NodeStanding>,
        titles: HashMap<Uuid, String>,
        incidents: Vec<(Uuid, String)>,
        suggestions: Vec<(Uuid, Uuid, String)>,
    }
    impl World {
        fn new() -> Self {
            World { standings: HashMap::new(), titles: HashMap::new(), incidents: vec![], suggestions: vec![] }
        }
        fn node(&mut self, title: &str, actor: NextActor) -> Uuid {
            let id = Uuid::new_v4();
            self.titles.insert(id, title.into());
            self.standings.insert(id, standing(id, actor));
            id
        }
        fn facts(&self) -> Facts<'_> {
            Facts { standings: &self.standings, titles: &self.titles, incidents: &self.incidents, suggestions: &self.suggestions }
        }
    }

    fn store() -> (FleetStore, std::path::PathBuf) {
        let root = tod_test_util::scratch_dir(format!("tod-notify-{}", Uuid::new_v4()));
        (FleetStore::open(&root).unwrap(), root)
    }

    fn desktop_all() -> Notifications {
        let mut p = Notifications::default();
        for k in KINDS.iter() {
            p.kinds.insert(k.key.into(), Delivery::Desktop);
        }
        p.group_secs = 0;
        p
    }

    #[test]
    fn each_kind_is_read_from_the_fact_that_signals_it() {
        let mut w = World::new();
        w.node("ask", you(YouReason::Request { count: 1, ended: None }));
        w.node("perm", you(YouReason::Permission { title: "rm".into(), ended: None }));
        w.node("fail", you(YouReason::Failed { error: "boom".into() }));
        w.node("ended", you(YouReason::Request { count: 1, ended: Some(Box::new(YouReason::Paused)) }));
        w.node("draft", you(YouReason::DraftReady { detail: None }));
        w.node("idle", you(YouReason::NotStarted));
        w.node("paused", you(YouReason::Paused));
        w.node("fin", NextActor::Done);
        let deferred = w.node("later", you(YouReason::Failed { error: "x".into() }));
        w.standings.get_mut(&deferred).unwrap().deferred = Some(crate::next_actor::Deferral { until: None, deferred_at: 1 });
        w.incidents.push((Uuid::new_v4(), "Linear is down".into()));
        w.suggestions.push((Uuid::new_v4(), Uuid::new_v4(), "Add a check".into()));
        let mut kinds: Vec<&str> = detect(&w.facts()).iter().map(|e| e.kind).collect();
        kinds.sort();
        assert_eq!(kinds, ["decision", "decision", "done", "incident", "review", "stopped", "stopped", "suggest"]);
    }

    #[test]
    fn a_kind_is_baselined_first_then_each_event_is_told_once_across_restarts() {
        let (fleet, root) = store();
        let mut w = World::new();
        w.node("old", you(YouReason::Request { count: 1, ended: None }));
        let mut prefs = Notifications::default(); // decision is Desktop, done is In tod
        prefs.group_secs = 0;
        let spy = Spy::default();
        let state = State::default();
        let r = pass_with(&fleet, &w.facts(), &prefs, 1000, 12, &spy, &state).unwrap();
        assert!(r.told.is_empty() && !r.baselined.is_empty());
        assert!(spy.0.borrow().is_empty(), "what already held is not news");

        let fresh = w.node("Fix sync", you(YouReason::Request { count: 1, ended: None }));
        let r = pass_with(&fleet, &w.facts(), &prefs, 2000, 12, &spy, &state).unwrap();
        assert_eq!(r.told.len(), 1);
        {
            let sent = spy.0.borrow();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].title, "Fix sync");
            assert_eq!(sent[0].link.as_deref(), Some(format!("tod://node/{fresh}").as_str()));
        }
        // Again, and from a new process (new state): nothing more.
        pass_with(&fleet, &w.facts(), &prefs, 3000, 12, &spy, &state).unwrap();
        pass_with(&fleet, &w.facts(), &prefs, 4000, 12, &spy, &State::default()).unwrap();
        assert_eq!(spy.0.borrow().len(), 1);
        drop(fleet);
        let reopened = FleetStore::open(&root).unwrap();
        pass_with(&reopened, &w.facts(), &prefs, 5000, 12, &spy, &State::default()).unwrap();
        assert_eq!(spy.0.borrow().len(), 1);
    }

    #[test]
    fn off_and_in_tod_are_not_the_daemons_and_a_failed_delivery_is_an_error_not_a_record() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let mut prefs = desktop_all();
        prefs.kinds.insert("decision".into(), Delivery::InTod);
        prefs.kinds.insert("stopped".into(), Delivery::Off);
        let spy = Spy::default();
        let state = State::default();
        pass_with(&fleet, &w.facts(), &prefs, 1, 12, &spy, &state).unwrap();
        w.node("a", you(YouReason::Request { count: 1, ended: None }));
        w.node("b", you(YouReason::Failed { error: "e".into() }));
        w.node("c", you(YouReason::DraftReady { detail: None }));
        pass_with(&fleet, &w.facts(), &prefs, 2, 12, &spy, &state).unwrap();
        let sent = spy.0.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "c");
        drop(sent);
        w.node("d", NextActor::Done);
        let error = pass_with(&fleet, &w.facts(), &prefs, 3, 12, &Broken, &state).unwrap_err();
        assert!(format!("{error:#}").contains("nowhere to show it"));
        pass_with(&fleet, &w.facts(), &prefs, 4, 12, &spy, &state).unwrap();
        assert_eq!(spy.0.borrow().last().unwrap().title, "d", "the failed one is tried again");
    }

    #[test]
    fn quiet_hours_hold_and_then_one_summary_arrives_and_grouping_waits() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let mut prefs = desktop_all();
        prefs.quiet = true; // 22 to 8
        let spy = Spy::default();
        let state = State::default();
        pass_with(&fleet, &w.facts(), &prefs, 0, 12, &spy, &state).unwrap();
        w.node("a", you(YouReason::Request { count: 1, ended: None }));
        w.node("b", you(YouReason::Failed { error: "e".into() }));
        pass_with(&fleet, &w.facts(), &prefs, 10, 23, &spy, &state).unwrap();
        assert!(spy.0.borrow().is_empty());
        pass_with(&fleet, &w.facts(), &prefs, 20, 8, &spy, &state).unwrap();
        assert_eq!(spy.0.borrow().len(), 1);
        assert!(spy.0.borrow()[0].title.contains("2 things"));

        prefs.quiet = false;
        prefs.group_secs = 10;
        w.node("c", you(YouReason::Request { count: 1, ended: None }));
        pass_with(&fleet, &w.facts(), &prefs, 100_000, 12, &spy, &state).unwrap();
        assert_eq!(spy.0.borrow().len(), 1, "waits to group");
        pass_with(&fleet, &w.facts(), &prefs, 110_000, 12, &spy, &state).unwrap();
        assert_eq!(spy.0.borrow().len(), 2);
    }

    #[test]
    fn quiet_hours_cross_midnight_and_a_test_is_labelled() {
        let mut p = Notifications::default();
        assert!(!in_quiet_hours(&p, 23));
        p.quiet = true;
        assert!(in_quiet_hours(&p, 23) && in_quiet_hours(&p, 3) && !in_quiet_hours(&p, 8) && !in_quiet_hours(&p, 12));
        let spy = Spy::default();
        send_test(&spy).unwrap();
        assert!(spy.0.borrow()[0].title.contains("test"));
    }
}
