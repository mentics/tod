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
//! | `incident` | an open incident (once for it, not once for each parked task) |
//! | `suggest` | an open suggestion |
//! | `reply` | a freeform chat (`outline` protocol) the user has written in whose latest turn is the agent's, with words |
//! | `metric` | a watched metric whose latest window is past its threshold ([`crate::self_improvement::metrics`]) |
//!
//! **Where it goes.** Every event of a kind that is not Off becomes a
//! *notice* (`machine_settings::notices`), which the ZGX app lists with an
//! unread count: "In tod" is only that. A kind set to Desktop is also sent to
//! the system once ([`Deliver`]): on macOS through `terminal-notifier` when it
//! is installed (a click opens the task) and `osascript` otherwise (it cannot).
//!
//! **Once only.** Each event has a key (the node and the moment its standing
//! began, an incident's id, a suggestion's id, a chat turn, a metric's episode)
//! recorded in `notification_delivered` after it is told. A kind's first look
//! records what already holds as a baseline, told to nobody and no notice, so
//! turning a kind on does not announce the past. A matter settled before it is
//! told is simply not detected any more, so it is never told late.
//!
//! **Only when tod isn't in front.** With the setting on (the default) a
//! desktop notification is held while a tod window is the frontmost
//! application ([`FrontApp`]; on macOS `lsappinfo`, asked when something is
//! due, never polled by the app) and sent on the first pass after tod loses
//! focus, if the matter is still unsettled then; the notice is in the app
//! meanwhile. A failure to learn the front application is an error, not a
//! guess.
//!
//! **Clear once settled.** A notice whose event is no longer detected is
//! marked settled, and its Notification Center entry is removed
//! (`terminal-notifier -remove <group>`, once no unsettled notice shares the
//! group). A notification `osascript` showed cannot be removed, and is not
//! recorded as removable.
//!
//! **Muted tasks** (`notification_muted`) make no notice and send nothing,
//! for every kind; their older notices settle as usual.
//!
//! Quiet hours hold desktop events until they end, then they arrive together;
//! "Wait to group" sends what has waited that long as one.

use tod_store::outline::DisplayTitle as _;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use tod_store::fleet::FleetStore;
use tod_store::interview::InterviewCommand;
use tod_store::machine_settings::{self, ACTOR_DAEMON, Delivery, KINDS, NewNotice, Notifications, Op};
use uuid::Uuid;

use crate::next_actor::{NextActor, NodeStanding, YouReason};

pub const ACTOR: &str = ACTOR_DAEMON;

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
    /// What the event is an episode of, when the same thing can be told again
    /// after it settles (a metric's id); empty otherwise.
    pub matter: String,
}

/// What a notification says, as handed to the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
    /// The `tod://` link a click opens, when the platform can.
    pub link: Option<String>,
    pub sound: bool,
    /// Names it in Notification Center, so it can be removed when settled.
    pub group: String,
}

/// Where a notification goes. Tests use a double.
pub trait Deliver {
    /// Show it. `true` when it can be removed later by [`Deliver::remove`].
    fn deliver(&self, notification: &Notification) -> Result<bool>;
    /// Take the notifications under `group` out of the system's list.
    fn remove(&self, group: &str) -> Result<()>;
}

/// Whether one of tod's own windows is the frontmost application.
pub trait FrontApp {
    fn tod_in_front(&self) -> Result<bool>;
}

/// The list of notices in the app.
pub const NOTICES_LINK: &str = "tod://notifications";

/// The longest socket path every system takes: macOS allows 103 bytes, Linux 107.
const SOCKET_PATH_LIMIT: usize = 103;

/// Where the running app listens for the links clicked in notifications: in
/// the data root, or, when that path is too long for a socket, in the user's
/// cache directory under a name made from the data root's.
pub fn link_socket(root: &Path) -> PathBuf {
    let own = root.join("link.sock");
    if own.as_os_str().len() <= SOCKET_PATH_LIMIT {
        return own;
    }
    // Without a cache directory the long path stays, and listening says why it fails.
    let Some(cache) = dirs::cache_dir() else { return own };
    use sha2::Digest;
    let digest = sha2::Sha256::digest(own.as_os_str().as_encoded_bytes());
    let name: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    cache.join("tod").join(format!("link-{name}.sock"))
}

/// What `terminal-notifier` runs on a click: hand the link to the running
/// window, which brings itself to the front. With no window listening, the
/// system opens the link (the registered app is started).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn click_command(socket: &Path, link: &str) -> String {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let link = quoted(link);
    format!("printf %s {link} | /usr/bin/nc -U -w 2 {} || /usr/bin/open {link}", quoted(&socket.to_string_lossy()))
}

/// The operating system's own notification. On macOS a click shows what it is
/// about when `terminal-notifier` is installed (Homebrew); `osascript`
/// otherwise.
pub struct System {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    link_socket: PathBuf,
}

impl System {
    pub fn new(root: &Path) -> Self {
        Self { link_socket: link_socket(root) }
    }
}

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
    fn deliver(&self, n: &Notification) -> Result<bool> {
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
            cmd.arg("-title").arg(plain(&n.title)).arg("-message").arg(plain(&n.body)).arg("-group").arg(&n.group);
            if let Some(link) = &n.link {
                cmd.arg("-execute").arg(click_command(&self.link_socket, link));
            }
            if n.sound {
                cmd.arg("-sound").arg("default");
            }
            let out = cmd.output().with_context(|| format!("could not run {} to show a notification", notifier.display()))?;
            if !out.status.success() {
                bail!("terminal-notifier could not show the notification: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            return Ok(true);
        }
        #[cfg(target_os = "macos")]
        {
            // Without terminal-notifier there is no click action and nothing
            // to remove: the body names the task instead.
            // The text goes in as arguments, never into the script, so a task's
            // title cannot be read as AppleScript.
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
            Ok(false)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = n;
            bail!("desktop notifications are only built for macOS; tod cannot show this one on this system")
        }
    }

    fn remove(&self, group: &str) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let notifier = terminal_notifier().context("terminal-notifier is gone, so tod cannot clear a settled notification")?;
            let out = std::process::Command::new(&notifier)
                .arg("-remove")
                .arg(group)
                .output()
                .with_context(|| format!("could not run {} to clear a notification", notifier.display()))?;
            if !out.status.success() {
                bail!("terminal-notifier could not clear {group}: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = group;
            bail!("desktop notifications are only built for macOS; tod cannot clear one on this system")
        }
    }
}

/// The executable name of tod's own windows.
pub const TOD_EXECUTABLE: &str = "tod";

/// Whether the frontmost process, by its executable's file name, is a tod window.
pub fn is_tod_executable(comm: &str) -> bool {
    let name = comm.trim().rsplit('/').next().unwrap_or("");
    name == TOD_EXECUTABLE
}

/// The pid in `lsappinfo info -only pid <asn>` output (`"pid"=123`).
pub fn parse_lsappinfo_pid(output: &str) -> Option<u32> {
    output.lines().find_map(|line| line.trim().strip_prefix("\"pid\"=")?.trim().parse().ok())
}

/// The system's answer: on macOS the frontmost application is asked of
/// `lsappinfo` (part of the system, no permission prompt, nothing to install),
/// its pid read, and that process's executable name compared with tod's.
/// Neither the app nor a heartbeat is involved, so a crashed window cannot
/// leave "in front" stuck on.
pub struct SystemFront;

impl FrontApp for SystemFront {
    fn tod_in_front(&self) -> Result<bool> {
        #[cfg(target_os = "macos")]
        {
            let run = |program: &str, args: &[&str]| -> Result<String> {
                let out = std::process::Command::new(program)
                    .args(args)
                    .output()
                    .with_context(|| format!("could not run {program} to see which application is in front"))?;
                if !out.status.success() {
                    bail!("{program} {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            };
            let asn = run("lsappinfo", &["front"])?;
            let asn = asn.trim();
            if asn.is_empty() {
                bail!("lsappinfo front named no application (no window session is open for tod-agentd)");
            }
            let info = run("lsappinfo", &["info", "-only", "pid", asn])?;
            let pid = parse_lsappinfo_pid(&info).with_context(|| format!("lsappinfo gave no pid for the front application: {info:?}"))?;
            let comm = run("ps", &["-p", &pid.to_string(), "-o", "comm="])?;
            Ok(is_tod_executable(&comm))
        }
        #[cfg(not(target_os = "macos"))]
        {
            bail!("tod cannot tell which application is in front on this system")
        }
    }
}

/// A watched metric that is past its threshold now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breach {
    pub id: String,
    pub name: String,
    pub summary: String,
}

/// A chat whose latest turn is the agent's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub conversation: Uuid,
    pub node: Option<Uuid>,
    pub seq: i64,
    pub body: String,
}

/// Facts the detection reads, gathered by the caller (or a test).
pub struct Facts<'a> {
    pub standings: &'a HashMap<Uuid, NodeStanding>,
    pub titles: &'a HashMap<Uuid, String>,
    /// (id, summary) of open incidents.
    pub incidents: &'a [(Uuid, String)],
    /// (id, node, title) of open suggestions.
    pub suggestions: &'a [(Uuid, Uuid, String)],
    pub replies: &'a [Reply],
    pub breaches: &'a [Breach],
    /// The open episode of each matter (a metric's id): its event key.
    pub episodes: &'a BTreeMap<String, String>,
    pub now: i64,
}

fn title_of(titles: &HashMap<Uuid, String>, node: Uuid) -> String {
    titles.get(&node).cloned().unwrap_or_else(|| node.to_string())
}

fn excerpt(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut out: String = first.chars().take(140).collect();
    if first.chars().count() > 140 {
        out.push('…');
    }
    out
}

/// Every event that holds now, of every detected kind.
pub fn detect(facts: &Facts<'_>) -> Vec<Event> {
    let mut out = Vec::new();
    for (node, standing) in facts.standings {
        let subject = title_of(facts.titles, *node);
        let mut push = |kind: &'static str, since: i64, wanted: String| {
            out.push(Event {
                kind,
                key: format!("{kind}:{node}:{since}"),
                node: Some(*node),
                subject: subject.clone(),
                wanted,
                matter: String::new(),
            });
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
        out.push(Event {
            kind: "incident",
            key: format!("incident:{id}"),
            node: None,
            subject: summary.clone(),
            wanted: "A service or sign-in is down".into(),
            matter: String::new(),
        });
    }
    for (id, node, title) in facts.suggestions {
        out.push(Event {
            kind: "suggest",
            key: format!("suggest:{id}"),
            node: Some(*node),
            subject: title_of(facts.titles, *node),
            wanted: format!("tod suggests: {title}"),
            matter: String::new(),
        });
    }
    for reply in facts.replies {
        out.push(Event {
            kind: "reply",
            key: format!("reply:{}:{}", reply.conversation, reply.seq),
            node: reply.node,
            subject: reply.node.map(|n| title_of(facts.titles, n)).unwrap_or_else(|| "A chat".into()),
            wanted: format!("The agent replied: {}", excerpt(&reply.body)),
            matter: String::new(),
        });
    }
    for breach in facts.breaches {
        let key = facts.episodes.get(&breach.id).cloned().unwrap_or_else(|| format!("metric:{}:{}", breach.id, facts.now));
        out.push(Event { kind: "metric", key, node: None, subject: breach.name.clone(), wanted: breach.summary.clone(), matter: breach.id.clone() });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

fn node_link(node: Uuid) -> String {
    format!("tod://node/{node}")
}

/// The notification for one event, or a summary of several.
pub fn compose(events: &[&Event], sound: bool) -> Notification {
    match events {
        [one] => Notification {
            title: one.subject.clone(),
            body: one.wanted.clone(),
            link: Some(one.node.map_or_else(|| NOTICES_LINK.into(), node_link)),
            sound,
            group: format!("tod:event:{}", one.key),
        },
        many => {
            let mut lines: Vec<String> = many.iter().take(4).map(|e| format!("{}: {}", e.subject, e.wanted)).collect();
            if many.len() > 4 {
                lines.push(format!("and {} more", many.len() - 4));
            }
            // All about one task opens that task; else the list of notices.
            let node = many.first().and_then(|e| e.node).filter(|n| many.iter().all(|e| e.node == Some(*n)));
            Notification {
                title: format!("tod: {} things need a look", many.len()),
                body: lines.join("\n"),
                link: Some(node.map_or_else(|| NOTICES_LINK.into(), node_link)),
                sound,
                group: format!("tod:summary:{}", many.first().map(|e| e.key.as_str()).unwrap_or("")),
            }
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
    /// Keys of events told on the desktop, in one notification or several.
    pub told: Vec<String>,
    /// Kinds whose baseline was taken this pass.
    pub baselined: Vec<&'static str>,
    /// Keys that became notices this pass.
    pub noticed: Vec<String>,
    /// Keys of notices whose matter settled this pass.
    pub settled: Vec<String>,
    /// Desktop delivery was held because a tod window is in front.
    pub held_for_front: bool,
}

/// Decide and deliver, from the facts and the settings. The store is read and
/// written through `fleet`; `deliver` is the platform and `front` says whether
/// tod is in front.
#[allow(clippy::too_many_arguments)]
pub fn pass_with(
    fleet: &FleetStore,
    facts: &Facts<'_>,
    prefs: &Notifications,
    now: i64,
    hour: u32,
    deliver: &dyn Deliver,
    front: &dyn FrontApp,
    state: &State,
) -> Result<Report> {
    let mut report = Report::default();
    let (told, baselined, notices, muted) = fleet.read(|conn| {
        Ok((
            machine_settings::delivered_keys(conn)?,
            machine_settings::baselined_kinds(conn)?,
            machine_settings::notices(conn)?,
            machine_settings::muted_nodes(conn)?,
        ))
    })?;
    let events = detect(facts);
    let present: BTreeSet<&str> = events.iter().map(|e| e.key.as_str()).collect();
    let mut errors: Vec<anyhow::Error> = Vec::new();

    // Episodes: a matter's key is kept while it holds, so a recovery and a
    // later breach are two events.
    let open: BTreeMap<String, String> = events.iter().filter(|e| !e.matter.is_empty()).map(|e| (e.matter.clone(), e.key.clone())).collect();
    let closed: Vec<String> = facts.episodes.keys().filter(|m| !open.contains_key(*m)).cloned().collect();
    let opened: Vec<(String, String)> = open.iter().filter(|(m, _)| !facts.episodes.contains_key(*m)).map(|(m, k)| (m.clone(), k.clone())).collect();
    if !closed.is_empty() || !opened.is_empty() {
        fleet.interview(ACTOR, InterviewCommand::MachineSettings(Op::SetMatters { opened, closed, at: now }))?;
    }

    // Settled: a notice whose event no longer holds. Its desktop entry goes
    // first, so a failed removal is tried again next pass.
    let still_open = |group: &str, except: &BTreeSet<&str>| {
        notices.iter().any(|n| n.settled_at.is_none() && n.desktop_group.as_deref() == Some(group) && !except.contains(n.key.as_str()) && present.contains(n.key.as_str()))
    };
    let gone: Vec<&machine_settings::Notice> = notices.iter().filter(|n| n.settled_at.is_none() && !present.contains(n.key.as_str())).collect();
    let gone_keys: BTreeSet<&str> = gone.iter().map(|n| n.key.as_str()).collect();
    let mut removed_groups = BTreeSet::new();
    let mut settled = Vec::new();
    for notice in &gone {
        if let Some(group) = notice.desktop_group.as_deref()
            && !still_open(group, &gone_keys)
            && !removed_groups.contains(group)
        {
            match deliver.remove(group) {
                Ok(()) => {
                    removed_groups.insert(group.to_string());
                }
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            }
        }
        settled.push(notice.key.clone());
    }
    if !settled.is_empty() {
        fleet.interview(ACTOR, InterviewCommand::MachineSettings(Op::SettleNotices { keys: settled.clone(), at: now }))?;
        report.settled = settled;
    }

    // First look at a kind: what holds now is the past, not news.
    for kind in KINDS.iter().filter(|k| prefs.delivery(k.key) != Delivery::Off && !baselined.contains(k.key)) {
        let keys: Vec<String> = events.iter().filter(|e| e.kind == kind.key).map(|e| e.key.clone()).collect();
        record(fleet, kind.key, keys, "baseline", true, now)?;
        report.baselined.push(kind.key);
    }
    let known: BTreeSet<&str> = notices.iter().map(|n| n.key.as_str()).collect();
    let live: Vec<&Event> = events.iter().filter(|e| e.node.is_none_or(|n| !muted.contains(&n))).collect();

    // Every event of a kind that is not Off is a notice in the app.
    let new: Vec<&Event> = live
        .iter()
        .copied()
        .filter(|e| prefs.delivery(e.kind) != Delivery::Off && baselined.contains(e.kind) && !told.contains(&e.key) && !known.contains(e.key.as_str()))
        .collect();
    // Desktop: events of a Desktop kind not yet told (including ones a front
    // window or quiet hours held).
    let fresh: Vec<&Event> = live
        .iter()
        .copied()
        .filter(|e| prefs.delivery(e.kind) == Delivery::Desktop && baselined.contains(e.kind) && !told.contains(&e.key))
        .collect();
    let to_add: Vec<NewNotice> = new
        .iter()
        .map(|e| NewNotice { key: e.key.clone(), kind: e.kind.into(), node: e.node, subject: e.subject.clone(), wanted: e.wanted.clone(), matter: e.matter.clone(), at: now })
        .collect();
    if !to_add.is_empty() {
        fleet.interview(ACTOR, InterviewCommand::MachineSettings(Op::AddNotices { notices: to_add }))?;
        report.noticed = new.iter().map(|e| e.key.clone()).collect();
    }

    let mut first_seen = state.first_seen.lock().expect("notification timers");
    let current: BTreeSet<&str> = fresh.iter().map(|e| e.key.as_str()).collect();
    first_seen.retain(|key, _| current.contains(key.as_str()));
    for event in &fresh {
        first_seen.entry(event.key.clone()).or_insert(now);
    }
    let held = fresh.is_empty() || in_quiet_hours(prefs, hour) || {
        let oldest = fresh.iter().map(|e| first_seen[&e.key]).min().unwrap_or(now);
        prefs.group_secs > 0 && now - oldest < i64::from(prefs.group_secs) * 1000
    };
    if !held {
        if prefs.only_when_away && front.tod_in_front().context("could not tell whether tod is in front, so the desktop notification was held")? {
            report.held_for_front = true;
        } else {
            let notification = compose(&fresh, prefs.sound);
            let removable = deliver.deliver(&notification)?;
            for kind in KINDS.iter().map(|k| k.key) {
                let keys: Vec<String> = fresh.iter().filter(|e| e.kind == kind).map(|e| e.key.clone()).collect();
                record(fleet, kind, keys, "delivered", false, now)?;
            }
            if removable {
                let keys = fresh.iter().map(|e| e.key.clone()).collect();
                fleet.interview(ACTOR, InterviewCommand::MachineSettings(Op::NoticesDelivered { keys, group: notification.group, at: now }))?;
            }
            for event in &fresh {
                first_seen.remove(&event.key);
                report.told.push(event.key.clone());
            }
        }
    }
    if let Some(first) = errors.into_iter().next() {
        return Err(first);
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

/// The chats whose latest turn is an agent's words, in a conversation the
/// user has written in: freeform (`outline`) only, never a lifecycle session.
pub fn replies(conn: &Connection) -> Result<Vec<Reply>> {
    use tod_store::outline::uuid_blob::blob_to_uuid;
    let mut stmt = conn.prepare(
        "SELECT c.id, c.focus_node_id, t.seq, t.body
         FROM conversations c
         JOIN conversation_turns t ON t.conversation_id = c.id
          AND t.seq = (SELECT MAX(seq) FROM conversation_turns WHERE conversation_id = c.id)
         WHERE c.protocol = 'outline' AND t.role = 'agent' AND TRIM(t.body) <> ''
           AND EXISTS (SELECT 1 FROM conversation_turns u WHERE u.conversation_id = c.id AND u.role = 'user')
         ORDER BY c.id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<Vec<u8>>>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, node, seq, body) = row?;
        out.push(Reply { conversation: blob_to_uuid(&id)?, node: node.map(|n| blob_to_uuid(&n)).transpose()?, seq, body });
    }
    Ok(out)
}

/// The watched metrics now past their thresholds.
pub fn breaches(fleet: &FleetStore, root: &Path, now: i64) -> Result<Vec<Breach>> {
    use crate::self_improvement::{metrics, schedule};
    if fleet.read(|conn| Ok(tod_store::improvement_local::metrics(conn)?.is_empty()))? {
        return Ok(Vec::new());
    }
    let base = schedule::base_items(fleet, root)?;
    fleet.read(|conn| {
        let mut out = Vec::new();
        for metric in tod_store::improvement_local::metrics(conn)? {
            let Some(config) = schedule::configs(conn, std::slice::from_ref(&metric.view_id))?.remove(&metric.view_id) else {
                // A metric whose view is gone is shown as such where it is
                // listed; it is not an alert.
                continue;
            };
            let evaluated = metrics::evaluate(conn, &metric, &metrics::members(&base, &config), now)?;
            if evaluated.breached {
                out.push(Breach { id: metric.id.clone(), name: format!("{} is {} its threshold", metric.name, metric.direction), summary: metrics::summary(&metric, Some(&evaluated)) });
            }
        }
        Ok(out)
    })
}

/// The daemon's pass: gather the facts and run [`pass_with`] with the
/// system's notifications.
pub fn pass(fleet: &FleetStore, root: &Path, now: i64, state: &State) -> Result<Report> {
    let (prefs, any_open) = fleet.read(|conn| {
        Ok((machine_settings::notifications(conn)?, machine_settings::notices(conn)?.iter().any(|n| n.settled_at.is_none())))
    })?;
    if !any_open && KINDS.iter().all(|k| prefs.delivery(k.key) == Delivery::Off) {
        return Ok(Report::default());
    }
    let standings = crate::next_actor::compute(fleet, root)?;
    let breached = if prefs.delivery("metric") != Delivery::Off || any_open { breaches(fleet, root, now)? } else { Vec::new() };
    let (titles, incidents, suggestions, replied, episodes) = fleet.read(|conn| {
        let titles: HashMap<_, _> =
            tod_store::outline::repos::NodeRepo::new(conn).list_all()?.into_iter().map(|n| (n.id, n.display_title())).collect();
        let incidents = tod_store::incidents::list_open(conn)?.into_iter().map(|i| (i.id, i.summary)).collect::<Vec<_>>();
        let mut suggestions = Vec::new();
        let mut stmt = conn.prepare("SELECT id, node_id, title FROM node_suggestions WHERE status = 'open'")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, String>(2)?)))? {
            let (id, node, title) = row?;
            suggestions.push((tod_store::outline::uuid_blob::blob_to_uuid(&id)?, tod_store::outline::uuid_blob::blob_to_uuid(&node)?, title));
        }
        let replied = replies(conn)?;
        Ok((titles, incidents, suggestions, replied, machine_settings::matters(conn)?))
    })?;
    use chrono::Timelike;
    let hour = chrono::Local::now().hour();
    pass_with(
        fleet,
        &Facts { standings: &standings, titles: &titles, incidents: &incidents, suggestions: &suggestions, replies: &replied, breaches: &breached, episodes: &episodes, now },
        &prefs,
        now,
        hour,
        &System::new(root),
        &SystemFront,
        state,
    )
}

/// Send one clearly labelled notification now, to see that delivery works.
pub fn send_test(deliver: &dyn Deliver) -> Result<()> {
    deliver
        .deliver(&Notification {
            title: "tod test notification".into(),
            body: "This is a test from tod. Nothing needs you.".into(),
            link: Some(NOTICES_LINK.into()),
            sound: false,
            group: "tod:test".into(),
        })
        .map(|_| ())
}

/// Answer the "Test sending" asks Settings recorded (`Op::RequestTest`): send
/// one notification through `deliver` for each and record how it went. This is
/// the daemon's, run on every tick whatever the kinds are set to, so the user
/// can see that delivery works before relying on it. A test is sent even while
/// tod is in front: the user asked for it. A failure is recorded for the app
/// to show and also returned, so the daemon logs it.
pub fn serve_test_requests(fleet: &FleetStore, deliver: &dyn Deliver, now: i64) -> Result<usize> {
    let waiting = fleet.read(machine_settings::pending_tests)?;
    let mut failures: Vec<String> = Vec::new();
    for test in &waiting {
        let outcome = send_test(deliver);
        let error = outcome.as_ref().err().map(|e| format!("{e:#}"));
        if let Some(error) = &error {
            failures.push(error.clone());
        }
        fleet.interview(ACTOR, InterviewCommand::MachineSettings(Op::RecordTest { id: test.id, error, at: now }))?;
    }
    if let Some(first) = failures.first() {
        bail!("a test notification could not be sent: {first}");
    }
    Ok(waiting.len())
}

/// One way a notification can reach the user, and whether it works here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub name: &'static str,
    /// Whether tod can send through it on this system.
    pub available: bool,
    /// What it does, or why it is not available.
    pub note: String,
}

/// The ways to be told: the desktop now, Slack later. There is no phone delivery.
pub fn adapters() -> Vec<Adapter> {
    let desktop = if cfg!(target_os = "macos") {
        #[cfg(target_os = "macos")]
        let clickable = terminal_notifier().is_some();
        #[cfg(not(target_os = "macos"))]
        let clickable = false;
        if clickable {
            Adapter { name: "Desktop", available: true, note: "macOS notifications through terminal-notifier: a click opens the task and a settled one is cleared.".into() }
        } else {
            Adapter {
                name: "Desktop",
                available: true,
                note: "macOS notifications through osascript: no click action and none can be cleared. Install terminal-notifier (brew install terminal-notifier) for both.".into(),
            }
        }
    } else {
        Adapter { name: "Desktop", available: false, note: "Desktop notifications are only built for macOS.".into() }
    };
    vec![desktop, Adapter { name: "Slack", available: false, note: "Not built yet.".into() }]
}

/// Whether the system lets tod's notifications through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Permission {
    Granted,
    Denied,
    /// The system does not say; why, and what to look at instead.
    Unknown(String),
}

/// Whether macOS has permission to show tod's notifications, where that can be read.
///
/// macOS keeps this per application in a store no program may read, so it is
/// [`Permission::Unknown`] on macOS, saying which entry to look for in System
/// Settings. Elsewhere desktop delivery is not built, so there is nothing to allow.
pub fn permission() -> Permission {
    #[cfg(target_os = "macos")]
    {
        let who = if terminal_notifier().is_some() { "terminal-notifier" } else { "Script Editor (osascript)" };
        Permission::Unknown(format!(
            "macOS does not let a program read this. Open notification settings and check that {who} is allowed. Test sending shows whether one arrives."
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Permission::Unknown("Desktop notifications are only built for macOS, so there is nothing to allow.".into())
    }
}

/// The macOS settings page where notifications are allowed per application.
pub const NOTIFICATION_SETTINGS_URL: &str = "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

/// Open the system's notification settings, or say why it cannot.
pub fn open_permission_settings() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("open").arg(NOTIFICATION_SETTINGS_URL).output().context("could not run open to show the notification settings")?;
        if !out.status.success() {
            bail!("open could not show the notification settings: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        bail!("there are no system notification settings to open: desktop notifications are only built for macOS")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Spy {
        sent: RefCell<Vec<Notification>>,
        removed: RefCell<Vec<String>>,
        /// Whether a notification can be taken back (terminal-notifier) or not (osascript).
        cannot_remove: Cell<bool>,
    }
    impl Deliver for Spy {
        fn deliver(&self, n: &Notification) -> Result<bool> {
            self.sent.borrow_mut().push(n.clone());
            Ok(!self.cannot_remove.get())
        }
        fn remove(&self, group: &str) -> Result<()> {
            self.removed.borrow_mut().push(group.to_string());
            Ok(())
        }
    }
    impl Spy {
        fn sent(&self) -> std::cell::Ref<'_, Vec<Notification>> {
            self.sent.borrow()
        }
    }
    struct Broken;
    impl Deliver for Broken {
        fn deliver(&self, _: &Notification) -> Result<bool> {
            bail!("nowhere to show it")
        }
        fn remove(&self, _: &str) -> Result<()> {
            bail!("nowhere to clear it")
        }
    }
    struct Front(Cell<bool>);
    impl FrontApp for Front {
        fn tod_in_front(&self) -> Result<bool> {
            Ok(self.0.get())
        }
    }
    struct Blind;
    impl FrontApp for Blind {
        fn tod_in_front(&self) -> Result<bool> {
            bail!("lsappinfo is gone")
        }
    }
    fn away() -> Front {
        Front(Cell::new(false))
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
        replies: Vec<Reply>,
        breaches: Vec<Breach>,
        episodes: BTreeMap<String, String>,
        now: i64,
    }
    impl World {
        fn new() -> Self {
            World {
                standings: HashMap::new(),
                titles: HashMap::new(),
                incidents: vec![],
                suggestions: vec![],
                replies: vec![],
                breaches: vec![],
                episodes: BTreeMap::new(),
                now: 0,
            }
        }
        fn node(&mut self, title: &str, actor: NextActor) -> Uuid {
            let id = Uuid::new_v4();
            self.titles.insert(id, title.into());
            self.standings.insert(id, standing(id, actor));
            id
        }
        fn facts(&self) -> Facts<'_> {
            Facts {
                standings: &self.standings,
                titles: &self.titles,
                incidents: &self.incidents,
                suggestions: &self.suggestions,
                replies: &self.replies,
                breaches: &self.breaches,
                episodes: &self.episodes,
                now: self.now,
            }
        }
    }

    /// One pass as the daemon would run it, the metric episodes kept as it keeps them.
    fn run(fleet: &FleetStore, w: &mut World, prefs: &Notifications, now: i64, hour: u32, deliver: &dyn Deliver, front: &dyn FrontApp, state: &State) -> Result<Report> {
        w.now = now;
        w.episodes = fleet.read(machine_settings::matters)?;
        pass_with(fleet, &w.facts(), prefs, now, hour, deliver, front, state)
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

    fn notices(fleet: &FleetStore) -> Vec<machine_settings::Notice> {
        fleet.read(machine_settings::notices).unwrap()
    }

    fn ask() -> NextActor {
        you(YouReason::Request { count: 1, ended: None })
    }

    #[test]
    fn each_kind_is_read_from_the_fact_that_signals_it() {
        let mut w = World::new();
        w.node("ask", ask());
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
        w.replies.push(Reply { conversation: Uuid::new_v4(), node: None, seq: 4, body: "\nHere you go\nmore".into() });
        w.breaches.push(Breach { id: "m1".into(), name: "Rework is above its threshold".into(), summary: "3 vs 2".into() });
        let events = detect(&w.facts());
        let mut kinds: Vec<&str> = events.iter().map(|e| e.kind).collect();
        kinds.sort();
        assert_eq!(kinds, ["decision", "decision", "done", "incident", "metric", "reply", "review", "stopped", "stopped", "suggest"]);
        let reply = events.iter().find(|e| e.kind == "reply").unwrap();
        assert_eq!(reply.wanted, "The agent replied: Here you go");
        assert_eq!(events.iter().find(|e| e.kind == "metric").unwrap().matter, "m1");
    }

    #[test]
    fn a_kind_is_baselined_first_then_each_event_is_told_once_across_restarts() {
        let (fleet, root) = store();
        let mut w = World::new();
        w.node("old", ask());
        let mut prefs = Notifications::default(); // decision is Desktop, done is In tod
        prefs.group_secs = 0;
        let spy = Spy::default();
        let state = State::default();
        let r = run(&fleet, &mut w, &prefs, 1000, 12, &spy, &away(), &state).unwrap();
        assert!(r.told.is_empty() && !r.baselined.is_empty());
        assert!(spy.sent().is_empty(), "what already held is not news");
        assert!(notices(&fleet).is_empty(), "nor a notice");

        let fresh = w.node("Fix sync", ask());
        let r = run(&fleet, &mut w, &prefs, 2000, 12, &spy, &away(), &state).unwrap();
        assert_eq!(r.told.len(), 1);
        {
            let sent = spy.sent();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].title, "Fix sync");
            assert_eq!(sent[0].link.as_deref(), Some(format!("tod://node/{fresh}").as_str()));
        }
        // Again, and from a new process (new state): nothing more.
        run(&fleet, &mut w, &prefs, 3000, 12, &spy, &away(), &state).unwrap();
        run(&fleet, &mut w, &prefs, 4000, 12, &spy, &away(), &State::default()).unwrap();
        assert_eq!(spy.sent().len(), 1);
        drop(fleet);
        let reopened = FleetStore::open(&root).unwrap();
        run(&reopened, &mut w, &prefs, 5000, 12, &spy, &away(), &State::default()).unwrap();
        assert_eq!(spy.sent().len(), 1);
        assert_eq!(notices(&reopened).len(), 1);
    }

    #[test]
    fn in_tod_is_a_notice_and_nothing_on_the_desktop_off_is_neither_and_a_failed_delivery_is_an_error_not_a_record() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let mut prefs = desktop_all();
        prefs.kinds.insert("decision".into(), Delivery::InTod);
        prefs.kinds.insert("stopped".into(), Delivery::Off);
        let spy = Spy::default();
        let state = State::default();
        run(&fleet, &mut w, &prefs, 1, 12, &spy, &away(), &state).unwrap();
        w.node("a", ask());
        w.node("b", you(YouReason::Failed { error: "e".into() }));
        w.node("c", you(YouReason::DraftReady { detail: None }));
        run(&fleet, &mut w, &prefs, 2, 12, &spy, &away(), &state).unwrap();
        let sent = spy.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "c");
        drop(sent);
        let mut titles: Vec<String> = notices(&fleet).into_iter().map(|n| n.subject).collect();
        titles.sort();
        assert_eq!(titles, ["a", "c"], "In tod and Desktop are notices; Off is not");
        w.node("d", NextActor::Done);
        let error = run(&fleet, &mut w, &prefs, 3, 12, &Broken, &away(), &state).unwrap_err();
        assert!(format!("{error:#}").contains("nowhere to show it"));
        run(&fleet, &mut w, &prefs, 4, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().last().unwrap().title, "d", "the failed one is tried again");
        assert_eq!(notices(&fleet).len(), 3, "and is one notice, not two");
    }

    #[test]
    fn quiet_hours_hold_and_then_one_summary_arrives_and_grouping_waits() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let mut prefs = desktop_all();
        prefs.quiet = true; // 22 to 8
        let spy = Spy::default();
        let state = State::default();
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &away(), &state).unwrap();
        w.node("a", ask());
        w.node("b", you(YouReason::Failed { error: "e".into() }));
        run(&fleet, &mut w, &prefs, 10, 23, &spy, &away(), &state).unwrap();
        assert!(spy.sent().is_empty());
        assert_eq!(notices(&fleet).len(), 2, "the app lists them while the desktop waits");
        run(&fleet, &mut w, &prefs, 20, 8, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1);
        assert!(spy.sent()[0].title.contains("2 things"));

        prefs.quiet = false;
        prefs.group_secs = 10;
        w.node("c", ask());
        run(&fleet, &mut w, &prefs, 100_000, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1, "waits to group");
        run(&fleet, &mut w, &prefs, 110_000, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 2);
    }

    #[test]
    fn quiet_hours_cross_midnight_and_a_test_is_labelled() {
        let mut p = Notifications::default();
        assert!(!in_quiet_hours(&p, 23));
        p.quiet = true;
        assert!(in_quiet_hours(&p, 23) && in_quiet_hours(&p, 3) && !in_quiet_hours(&p, 8) && !in_quiet_hours(&p, 12));
        let spy = Spy::default();
        send_test(&spy).unwrap();
        assert!(spy.sent()[0].title.contains("test"));
    }

    #[test]
    fn while_tod_is_in_front_the_desktop_waits_and_goes_out_when_tod_loses_focus_if_still_open() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        assert!(prefs.only_when_away);
        let (spy, front, state) = (Spy::default(), Front(Cell::new(true)), State::default());
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &front, &state).unwrap();
        let first = w.node("first", ask());
        let r = run(&fleet, &mut w, &prefs, 1, 12, &spy, &front, &state).unwrap();
        assert!(r.held_for_front && spy.sent().is_empty());
        assert_eq!(notices(&fleet).len(), 1, "it shows in the app instead");
        // It is answered while the user looks at tod: never sent, and settled.
        w.standings.remove(&first);
        let second = w.node("second", ask());
        run(&fleet, &mut w, &prefs, 2, 12, &spy, &front, &state).unwrap();
        front.0.set(false);
        let r = run(&fleet, &mut w, &prefs, 3, 12, &spy, &front, &state).unwrap();
        assert!(!r.held_for_front);
        assert_eq!(spy.sent().len(), 1, "only what is still unsettled");
        assert_eq!(spy.sent()[0].title, "second");
        let _ = second;
        // The setting off sends it with tod in front.
        let mut prefs = prefs;
        prefs.only_when_away = false;
        front.0.set(true);
        w.node("third", ask());
        run(&fleet, &mut w, &prefs, 4, 12, &spy, &front, &state).unwrap();
        assert_eq!(spy.sent().len(), 2);
    }

    #[test]
    fn not_knowing_whether_tod_is_in_front_is_an_error_and_nothing_is_sent() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        let (spy, state) = (Spy::default(), State::default());
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &away(), &state).unwrap();
        w.node("a", ask());
        let error = run(&fleet, &mut w, &prefs, 1, 12, &spy, &Blind, &state).unwrap_err();
        assert!(format!("{error:#}").contains("lsappinfo is gone"), "{error:#}");
        assert!(spy.sent().is_empty());
        run(&fleet, &mut w, &prefs, 2, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1, "told once it can be known");
    }

    #[test]
    fn the_front_app_is_read_from_lsappinfo_and_ps() {
        assert_eq!(parse_lsappinfo_pid("\"pid\"=95295\n"), Some(95295));
        assert_eq!(parse_lsappinfo_pid("nothing"), None);
        assert!(is_tod_executable("/Users/x/target/debug/tod\n"));
        assert!(is_tod_executable("/Applications/tod.app/Contents/MacOS/tod"));
        assert!(is_tod_executable("tod"));
        assert!(!is_tod_executable("/Applications/Claude.app/Contents/MacOS/Claude"));
        assert!(!is_tod_executable("tod-agentd"), "the daemon is not a window");
        assert!(!is_tod_executable("tod-cli"));
    }

    #[test]
    fn a_settled_matter_is_removed_from_the_desktop_and_marked_settled() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        let (spy, state) = (Spy::default(), State::default());
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &away(), &state).unwrap();
        let a = w.node("a", ask());
        let b = w.node("b", you(YouReason::Failed { error: "e".into() }));
        run(&fleet, &mut w, &prefs, 1, 12, &spy, &away(), &state).unwrap();
        let group = spy.sent()[0].group.clone();
        assert!(group.starts_with("tod:summary:"), "two events went out as one");
        assert!(notices(&fleet).iter().all(|n| n.desktop_group.as_deref() == Some(group.as_str())));
        // One settles: the shared notification stays for the other.
        w.standings.remove(&a);
        let r = run(&fleet, &mut w, &prefs, 2, 12, &spy, &away(), &state).unwrap();
        assert_eq!(r.settled.len(), 1);
        assert!(spy.removed.borrow().is_empty());
        // The last settles: cleared once.
        w.standings.remove(&b);
        run(&fleet, &mut w, &prefs, 3, 12, &spy, &away(), &state).unwrap();
        run(&fleet, &mut w, &prefs, 4, 12, &spy, &away(), &state).unwrap();
        assert_eq!(*spy.removed.borrow(), [group]);
        assert!(notices(&fleet).iter().all(|n| n.settled_at.is_some()));
    }

    #[test]
    fn a_failed_removal_leaves_the_notice_open_to_try_again_and_an_unremovable_one_is_not_tracked() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        let (spy, state) = (Spy::default(), State::default());
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &away(), &state).unwrap();
        let a = w.node("a", ask());
        run(&fleet, &mut w, &prefs, 1, 12, &spy, &away(), &state).unwrap();
        w.standings.remove(&a);
        let error = run(&fleet, &mut w, &prefs, 2, 12, &Broken, &away(), &state).unwrap_err();
        assert!(format!("{error:#}").contains("nowhere to clear it"));
        assert!(notices(&fleet)[0].settled_at.is_none());
        run(&fleet, &mut w, &prefs, 3, 12, &spy, &away(), &state).unwrap();
        assert!(notices(&fleet)[0].settled_at.is_some());

        // osascript cannot take one back: nothing to remove later, still settled.
        let osa = Spy::default();
        osa.cannot_remove.set(true);
        let b = w.node("b", ask());
        run(&fleet, &mut w, &prefs, 4, 12, &osa, &away(), &state).unwrap();
        assert!(notices(&fleet).iter().find(|n| n.subject == "b").unwrap().desktop_group.is_none());
        w.standings.remove(&b);
        run(&fleet, &mut w, &prefs, 5, 12, &osa, &away(), &state).unwrap();
        assert!(osa.removed.borrow().is_empty());
        assert!(notices(&fleet).iter().all(|n| n.settled_at.is_some()));
    }

    #[test]
    fn a_muted_task_makes_no_notice_and_sends_nothing_for_any_kind() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        let (spy, state) = (Spy::default(), State::default());
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &away(), &state).unwrap();
        let quiet = w.node("quiet", ask());
        let loud = w.node("loud", ask());
        fleet.interview("user", InterviewCommand::MachineSettings(Op::Mute { node: quiet, muted: true, at: 1 })).unwrap();
        run(&fleet, &mut w, &prefs, 1, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1);
        assert_eq!(spy.sent()[0].title, "loud");
        assert_eq!(notices(&fleet).len(), 1);
        // Every kind: done, failed, a suggestion, a reply on the muted task.
        w.standings.insert(quiet, standing(quiet, you(YouReason::Failed { error: "x".into() })));
        w.suggestions.push((Uuid::new_v4(), quiet, "t".into()));
        w.replies.push(Reply { conversation: Uuid::new_v4(), node: Some(quiet), seq: 2, body: "hi".into() });
        run(&fleet, &mut w, &prefs, 2, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1);
        // Unmuted, what still holds is told.
        fleet.interview("user", InterviewCommand::MachineSettings(Op::Mute { node: quiet, muted: false, at: 3 })).unwrap();
        run(&fleet, &mut w, &prefs, 3, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 2);
        let _ = loud;
    }

    #[test]
    fn a_reply_is_told_once_and_settles_when_the_user_answers() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        let (spy, state) = (Spy::default(), State::default());
        let node = w.node("Plan", you(YouReason::Paused));
        run(&fleet, &mut w, &prefs, 0, 12, &spy, &away(), &state).unwrap();
        let conversation = Uuid::new_v4();
        w.replies.push(Reply { conversation, node: Some(node), seq: 2, body: "Try the other index".into() });
        run(&fleet, &mut w, &prefs, 1, 12, &spy, &away(), &state).unwrap();
        run(&fleet, &mut w, &prefs, 2, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1);
        assert_eq!(spy.sent()[0].title, "Plan");
        assert_eq!(spy.sent()[0].body, "The agent replied: Try the other index");
        // The user writes again: the latest turn is theirs, so the matter is settled.
        w.replies.clear();
        run(&fleet, &mut w, &prefs, 3, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.removed.borrow().len(), 1);
        // The next reply is another event.
        w.replies.push(Reply { conversation, node: Some(node), seq: 4, body: "Done".into() });
        run(&fleet, &mut w, &prefs, 4, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 2);
    }

    #[test]
    fn replies_are_read_from_freeform_chats_the_user_wrote_in() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE conversations (id BLOB PRIMARY KEY, focus_node_id BLOB, protocol TEXT);
             CREATE TABLE conversation_turns (id BLOB PRIMARY KEY, conversation_id BLOB, seq INTEGER, role TEXT, body TEXT);",
        )
        .unwrap();
        use tod_store::outline::uuid_blob::uuid_to_blob;
        let add = |protocol: &str, turns: &[(&str, &str)]| -> Uuid {
            let id = Uuid::new_v4();
            conn.execute("INSERT INTO conversations VALUES (?1, ?2, ?3)", rusqlite::params![uuid_to_blob(id), uuid_to_blob(Uuid::new_v4()), protocol]).unwrap();
            for (seq, (role, body)) in turns.iter().enumerate() {
                conn.execute(
                    "INSERT INTO conversation_turns VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![uuid_to_blob(Uuid::new_v4()), uuid_to_blob(id), seq as i64, role, body],
                )
                .unwrap();
            }
            id
        };
        let waiting = add("outline", &[("user", "hi"), ("agent", "Hello")]);
        add("outline", &[("user", "hi"), ("agent", "Hello"), ("user", "and?")]);
        add("outline", &[("user", "hi"), ("agent", "  ")]);
        add("outline", &[("agent", "unprompted")]);
        add("implement", &[("user", "go"), ("agent", "working")]);
        let found = replies(&conn).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].conversation, found[0].seq, found[0].body.as_str()), (waiting, 1, "Hello"));
    }

    #[test]
    fn a_metric_alert_is_told_once_per_episode_and_clears_when_back_in_range() {
        let (fleet, _root) = store();
        let mut w = World::new();
        let prefs = desktop_all();
        let (spy, state) = (Spy::default(), State::default());
        // Already past its threshold when the kind is first looked at: the past.
        w.breaches.push(Breach { id: "rework".into(), name: "Rework is above its threshold".into(), summary: "Rework: 3.00; alert when above 2.00".into() });
        run(&fleet, &mut w, &prefs, 1, 12, &spy, &away(), &state).unwrap();
        run(&fleet, &mut w, &prefs, 2, 12, &spy, &away(), &state).unwrap();
        assert!(spy.sent().is_empty() && notices(&fleet).is_empty(), "the same breach keeps its key and is not news");
        // Back in range, then past again: a new episode.
        w.breaches.clear();
        run(&fleet, &mut w, &prefs, 3, 12, &spy, &away(), &state).unwrap();
        assert!(fleet.read(machine_settings::matters).unwrap().is_empty());
        w.breaches.push(Breach { id: "rework".into(), name: "Rework is above its threshold".into(), summary: "Rework: 4.00; alert when above 2.00".into() });
        run(&fleet, &mut w, &prefs, 4, 12, &spy, &away(), &state).unwrap();
        run(&fleet, &mut w, &prefs, 5, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 1);
        assert_eq!(spy.sent()[0].title, "Rework is above its threshold");
        assert!(spy.sent()[0].body.contains("4.00"));
        assert_eq!(notices(&fleet).len(), 1);
        // In range again: removed and settled.
        w.breaches.clear();
        run(&fleet, &mut w, &prefs, 6, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.removed.borrow().len(), 1);
        assert!(notices(&fleet)[0].settled_at.is_some());
        // And a third episode is told again.
        w.breaches.push(Breach { id: "rework".into(), name: "Rework is above its threshold".into(), summary: "5.00".into() });
        run(&fleet, &mut w, &prefs, 7, 12, &spy, &away(), &state).unwrap();
        assert_eq!(spy.sent().len(), 2);
    }

    #[test]
    fn a_requested_test_is_sent_once_and_its_outcome_recorded() {
        let (fleet, _root) = store();
        let spy = Spy::default();
        assert_eq!(serve_test_requests(&fleet, &spy, 1).unwrap(), 0);
        assert!(spy.sent.borrow().is_empty());
        fleet.interview("user", InterviewCommand::MachineSettings(Op::RequestTest { at: 2 })).unwrap();
        assert_eq!(serve_test_requests(&fleet, &spy, 3).unwrap(), 1);
        assert_eq!(spy.sent.borrow().len(), 1);
        assert_eq!(spy.sent.borrow()[0].title, "tod test notification");
        let done = fleet.read(machine_settings::latest_test).unwrap().unwrap();
        assert_eq!((done.done_at, done.error), (Some(3), None));
        // Answered: the next pass sends nothing.
        assert_eq!(serve_test_requests(&fleet, &spy, 4).unwrap(), 0);
        assert_eq!(spy.sent.borrow().len(), 1);
    }

    #[test]
    fn a_long_data_root_still_has_a_socket_that_fits() {
        assert_eq!(link_socket(Path::new("/data")), Path::new("/data/link.sock"));
        let long = |end: &str| PathBuf::from(format!("/{}/{end}", "x".repeat(120)));
        let one = link_socket(&long("a"));
        assert!(one.as_os_str().len() <= SOCKET_PATH_LIMIT, "{}", one.display());
        assert_eq!(one, link_socket(&long("a")), "the app and the daemon agree");
        assert_ne!(one, link_socket(&long("b")), "each data root has its own");
    }

    #[test]
    fn a_click_opens_the_task_or_the_list_and_survives_quoting() {
        let node = Uuid::new_v4();
        let event = |key: &str, node: Option<Uuid>| Event { kind: "decision", key: key.into(), node, subject: "s".into(), wanted: "w".into(), matter: String::new() };
        let (a, b, c) = (event("a", Some(node)), event("b", Some(node)), event("c", None));
        assert_eq!(compose(&[&a, &b], false).link, Some(format!("tod://node/{node}")));
        assert_eq!(compose(&[&a, &c], false).link.as_deref(), Some(NOTICES_LINK));
        assert_eq!(compose(&[&c], false).link.as_deref(), Some(NOTICES_LINK));
        assert_eq!(
            click_command(Path::new("/a b/it's/link.sock"), NOTICES_LINK),
            r"printf %s 'tod://notifications' | /usr/bin/nc -U -w 2 '/a b/it'\''s/link.sock' || /usr/bin/open 'tod://notifications'"
        );
    }

    #[test]
    fn adapters_name_the_desktop_and_slack_and_never_a_phone() {
        let all = adapters();
        assert_eq!(all.iter().map(|a| a.name).collect::<Vec<_>>(), ["Desktop", "Slack"]);
        assert!(!all[1].available);
        assert!(all.iter().all(|a| !a.name.to_lowercase().contains("phone") && !a.note.to_lowercase().contains("phone")));
        assert!(matches!(permission(), Permission::Unknown(_)));
    }
}
