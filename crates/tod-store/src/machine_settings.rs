//! The choices the ZGX app keeps for this machine, in `tod.db` so the app,
//! `tod-agentd` (which will deliver notifications) and `tod-cli` read the same
//! ones: what tod tells the user about and how (`doc/redesign/settings.md`,
//! REQ-NOTIFY-01), and the shortcuts given to palette commands (REQ-KEYS-01).
//!
//! Machine-local: not synced, with no schema version, and not journaled (no
//! `journey_changes` trigger) because they arrange this machine's windows and
//! alerts and name no node (the delivered log names events by key, only so this
//! machine never tells the user the same thing twice; the notices and the muted tasks name a node by id, but are what this machine showed and silenced, not facts about the node). Only the user writes them; an agent session is
//! refused.
//!
//! A data root used before these lived in `tod.db` has them in
//! `zgx-notifications.json` and `zgx-command-keys.json`: the app imports each
//! once (`Op::ImportNotifications`, `Op::ImportCommandKeys`), recorded in
//! `machine_settings_imported` so the file is never read again.

use std::collections::BTreeMap;

use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid, uuid_to_blob};

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS notification_kinds (
        kind        TEXT PRIMARY KEY NOT NULL,
        delivery    TEXT NOT NULL CHECK (delivery IN ('off', 'in_tod', 'desktop'))
    );
    CREATE TABLE IF NOT EXISTS notification_settings (
        id              INTEGER PRIMARY KEY CHECK (id = 1),
        only_when_away  INTEGER NOT NULL,
        sound           INTEGER NOT NULL,
        badge           INTEGER NOT NULL,
        group_secs      INTEGER NOT NULL,
        quiet           INTEGER NOT NULL,
        quiet_from      INTEGER NOT NULL,
        quiet_to        INTEGER NOT NULL,
        updated_at      INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS command_keys (
        command     TEXT PRIMARY KEY NOT NULL,
        key         TEXT NOT NULL,
        primary_key INTEGER NOT NULL,
        alt         INTEGER NOT NULL,
        shift       INTEGER NOT NULL
    );
    -- What `tod-agentd` has already told the user, one row per event, so a
    -- restart never repeats it. `outcome` is `delivered` or `baseline` (true
    -- when delivery of that kind was first looked at: not told, so turning a
    -- kind on does not announce everything that already holds).
    CREATE TABLE IF NOT EXISTS notification_delivered (
        event_key   TEXT PRIMARY KEY NOT NULL,
        kind        TEXT NOT NULL,
        outcome     TEXT NOT NULL CHECK (outcome IN ('delivered', 'baseline')),
        at          INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS notification_baselines (
        kind        TEXT PRIMARY KEY NOT NULL,
        at          INTEGER NOT NULL
    );
    -- The notices the app lists (`doc/redesign/settings.md`): one per event
    -- told, kept until read and settled. `matter` names what an event is about
    -- apart from its key (a metric's id), so a later episode of the same
    -- matter is a new event. `desktop_group` is the Notification Center group
    -- it went out under, removed when the matter settles.
    CREATE TABLE IF NOT EXISTS notices (
        event_key     TEXT PRIMARY KEY NOT NULL,
        kind          TEXT NOT NULL,
        node          BLOB,
        subject       TEXT NOT NULL,
        wanted        TEXT NOT NULL,
        matter        TEXT NOT NULL DEFAULT '',
        created_at    INTEGER NOT NULL,
        read_at       INTEGER,
        settled_at    INTEGER,
        desktop_group TEXT,
        desktop_at    INTEGER
    );
    -- The event key of each matter's open episode (a metric's), so a breach
    -- keeps one key while it holds and a later breach is a new event.
    CREATE TABLE IF NOT EXISTS notification_matters (
        matter      TEXT PRIMARY KEY NOT NULL,
        event_key   TEXT NOT NULL,
        at          INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS notification_muted (
        node        BLOB PRIMARY KEY NOT NULL,
        at          INTEGER NOT NULL
    );
    -- A secret changed in Settings (`doc/redesign/settings.md`): which field and
    -- whether it was set or removed, for Activity. Never the value.
    CREATE TABLE IF NOT EXISTS secret_changes (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        field   TEXT NOT NULL,
        change  TEXT NOT NULL CHECK (change IN ('set', 'removed')),
        at      INTEGER NOT NULL
    );
    -- Test sending in Settings: the app asks, `tod-agentd` sends one
    -- notification through its own delivery and records how it went, so the
    -- app can show it. Machine-local, like the rest.
    CREATE TABLE IF NOT EXISTS notification_tests (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        requested_at  INTEGER NOT NULL,
        done_at       INTEGER,
        error         TEXT
    );
    -- How often each palette command has been run from the palette, a menu or
    -- its key, which ranks the palette's commands (`doc/redesign/command-palette.md`).
    CREATE TABLE IF NOT EXISTS command_uses (
        command     TEXT PRIMARY KEY NOT NULL,
        uses        INTEGER NOT NULL CHECK (uses >= 0)
    );
    CREATE TABLE IF NOT EXISTS machine_settings_imported (
        name        TEXT PRIMARY KEY NOT NULL,
        at          INTEGER NOT NULL
    );
";

/// Where one kind of event is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Off,
    InTod,
    Desktop,
}

impl Delivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Delivery::Off => "off",
            Delivery::InTod => "in_tod",
            Delivery::Desktop => "desktop",
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        Ok(match text {
            "off" => Delivery::Off,
            "in_tod" => Delivery::InTod,
            "desktop" => Delivery::Desktop,
            other => bail!("{other} is not a way to be told"),
        })
    }
}

/// One kind of event: its key, and where it goes until the user says otherwise.
pub struct EventKind {
    pub key: &'static str,
    pub default: Delivery,
}

pub const KINDS: [EventKind; 8] = [
    EventKind { key: "decision", default: Delivery::Desktop },
    EventKind { key: "stopped", default: Delivery::Desktop },
    EventKind { key: "incident", default: Delivery::Desktop },
    EventKind { key: "reply", default: Delivery::Desktop },
    EventKind { key: "review", default: Delivery::InTod },
    EventKind { key: "done", default: Delivery::InTod },
    EventKind { key: "metric", default: Delivery::InTod },
    EventKind { key: "suggest", default: Delivery::Off },
];

/// What tod tells the user about, and how.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// Only what differs from a kind's default is stored.
    pub kinds: BTreeMap<String, Delivery>,
    pub only_when_away: bool,
    pub sound: bool,
    pub badge: bool,
    pub group_secs: u32,
    pub quiet: bool,
    pub quiet_from: u32,
    pub quiet_to: u32,
}

impl Default for Notifications {
    fn default() -> Self {
        Notifications {
            kinds: BTreeMap::new(),
            only_when_away: true,
            sound: false,
            badge: true,
            group_secs: 10,
            quiet: false,
            quiet_from: 22,
            quiet_to: 8,
        }
    }
}

impl Notifications {
    pub fn delivery(&self, key: &str) -> Delivery {
        self.kinds
            .get(key)
            .copied()
            .or_else(|| KINDS.iter().find(|kind| kind.key == key).map(|kind| kind.default))
            .unwrap_or(Delivery::Off)
    }

    fn check(&self) -> Result<()> {
        for key in self.kinds.keys() {
            ensure!(KINDS.iter().any(|kind| kind.key == key), "{key} is not a kind of event");
        }
        ensure!(self.group_secs <= 600, "grouping waits at most 600 seconds");
        ensure!(self.quiet_from < 24 && self.quiet_to < 24, "quiet hours are hours of the day, 0 to 23");
        Ok(())
    }
}

/// A key combination: a letter or digit with modifiers. `primary` is the
/// command key on macOS and Ctrl elsewhere.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
pub struct Key {
    pub key: char,
    pub primary: bool,
    pub alt: bool,
    pub shift: bool,
}

/// The shortcuts given to palette commands, by command id.
#[derive(Clone, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct CommandKeys {
    pub keys: BTreeMap<String, Key>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Replace the notification choices.
    PutNotifications { prefs: Notifications, at: i64 },
    /// Replace the command shortcuts.
    PutCommandKeys { keys: CommandKeys },
    /// Take in `zgx-notifications.json` (`prefs`, or `None` when there was no
    /// file) once; refused when this was done before.
    ImportNotifications { prefs: Option<Notifications>, at: i64 },
    /// As `ImportNotifications`, for `zgx-command-keys.json`.
    ImportCommandKeys { keys: Option<CommandKeys>, at: i64 },
    /// Commands were run: add each count to the command's uses (a window adds
    /// only what it counted itself, so two windows never overwrite each other).
    AddCommandUses { uses: Vec<(String, u32)> },
    /// Take in the counts of a window's `--state` file (`None` when there was
    /// none) once: each is added to what is stored; refused when done before.
    ImportCommandUses { uses: Option<BTreeMap<String, u32>>, at: i64 },
    /// The daemon's own record (not the user's choice): these events were
    /// told (`delivered`) or only noted (`baseline`), once each. A kind's
    /// baseline is recorded with its first batch.
    RecordDelivered { kind: String, keys: Vec<String>, outcome: String, baseline: bool, at: i64 },
    /// The daemon's own record: these events became notices (new ones only).
    AddNotices { notices: Vec<NewNotice> },
    /// The daemon's own record: these notices went to the desktop under `group`.
    NoticesDelivered { keys: Vec<String>, group: String, at: i64 },
    /// The daemon's own record: the matter of these notices is settled.
    SettleNotices { keys: Vec<String>, at: i64 },
    /// The daemon's own record: matters whose episode `opened` (matter, key)
    /// or `closed`.
    SetMatters { opened: Vec<(String, String)>, closed: Vec<String>, at: i64 },
    /// The user read these notices (`keys`), or every unread one (`all`).
    ReadNotices { keys: Vec<String>, all: bool, at: i64 },
    /// Mute a task (every kind) or turn it back on.
    Mute { node: Uuid, muted: bool, at: i64 },
    /// A secret was set (added or replaced) or removed in Settings. `field`
    /// names it ("GitHub token for acme/*"); the value is never recorded.
    RecordSecretChange { field: String, change: String, at: i64 },
    /// The user asks the daemon to send one test notification now.
    RequestTest { at: i64 },
    /// The daemon's own record: test `id` was sent (`error` is `None`) or
    /// could not be.
    RecordTest { id: i64, error: Option<String>, at: i64 },
}

/// One recorded secret change, for Activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretChange {
    pub id: i64,
    pub field: String,
    /// `set` or `removed`.
    pub change: String,
    pub at: i64,
}

/// The newest `limit` secret changes, newest first.
pub fn secret_changes(conn: &Connection, limit: usize) -> Result<Vec<SecretChange>> {
    let mut stmt = conn.prepare("SELECT id, field, change, at FROM secret_changes ORDER BY at DESC, id DESC LIMIT ?1")?;
    let rows = stmt.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], |r| {
        Ok(SecretChange { id: r.get(0)?, field: r.get(1)?, change: r.get(2)?, at: r.get(3)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One secret change by id.
pub fn secret_change(conn: &Connection, id: i64) -> Result<Option<SecretChange>> {
    Ok(conn
        .query_row("SELECT id, field, change, at FROM secret_changes WHERE id = ?1", [id], |r| {
            Ok(SecretChange { id: r.get(0)?, field: r.get(1)?, change: r.get(2)?, at: r.get(3)? })
        })
        .optional()?)
}

/// One request for a test notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub id: i64,
    pub requested_at: i64,
    /// When the daemon answered; `None` while it has not.
    pub done_at: Option<i64>,
    /// Why it could not be sent.
    pub error: Option<String>,
}

fn test_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<TestRun> {
    Ok(TestRun { id: row.get(0)?, requested_at: row.get(1)?, done_at: row.get(2)?, error: row.get(3)? })
}

/// The test notifications the daemon has not answered, oldest first.
pub fn pending_tests(conn: &Connection) -> Result<Vec<TestRun>> {
    let mut stmt = conn.prepare("SELECT id, requested_at, done_at, error FROM notification_tests WHERE done_at IS NULL ORDER BY id")?;
    let rows = stmt.query_map([], test_run)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The latest request for a test notification, answered or not.
pub fn latest_test(conn: &Connection) -> Result<Option<TestRun>> {
    Ok(conn
        .query_row("SELECT id, requested_at, done_at, error FROM notification_tests ORDER BY id DESC LIMIT 1", [], test_run)
        .optional()?)
}

/// A notice to add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewNotice {
    pub key: String,
    pub kind: String,
    pub node: Option<Uuid>,
    pub subject: String,
    pub wanted: String,
    pub matter: String,
    pub at: i64,
}

/// One notice as the app lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub key: String,
    pub kind: String,
    pub node: Option<Uuid>,
    pub subject: String,
    pub wanted: String,
    pub matter: String,
    pub created_at: i64,
    pub read_at: Option<i64>,
    pub settled_at: Option<i64>,
    pub desktop_group: Option<String>,
    pub desktop_at: Option<i64>,
}

/// The daemon's actor.
pub const ACTOR_DAEMON: &str = "notifications:daemon";
pub const IMPORT_NOTIFICATIONS: &str = "notifications";
pub const IMPORT_COMMAND_KEYS: &str = "command_keys";
pub const IMPORT_COMMAND_USES: &str = "command_uses";

/// Whether the legacy file named `name` was taken in (or found absent) already.
pub fn imported(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM machine_settings_imported WHERE name = ?1", [name], |_| Ok(()))
        .optional()?
        .is_some())
}

pub fn notifications(conn: &Connection) -> Result<Notifications> {
    let mut out = Notifications::default();
    let mut stmt = conn.prepare("SELECT kind, delivery FROM notification_kinds ORDER BY kind")?;
    for row in stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
        let (kind, delivery) = row?;
        out.kinds.insert(kind, Delivery::parse(&delivery)?);
    }
    let row = conn
        .query_row(
            "SELECT only_when_away, sound, badge, group_secs, quiet, quiet_from, quiet_to FROM notification_settings WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, u32>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, u32>(5)?,
                    row.get::<_, u32>(6)?,
                ))
            },
        )
        .optional()?;
    if let Some((only_when_away, sound, badge, group_secs, quiet, quiet_from, quiet_to)) = row {
        out = Notifications { kinds: out.kinds, only_when_away, sound, badge, group_secs, quiet, quiet_from, quiet_to };
    }
    Ok(out)
}

/// The events already told or noted.
pub fn delivered_keys(conn: &Connection) -> Result<std::collections::BTreeSet<String>> {
    let mut stmt = conn.prepare("SELECT event_key FROM notification_delivered")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Kinds whose baseline was taken.
pub fn baselined_kinds(conn: &Connection) -> Result<std::collections::BTreeSet<String>> {
    let mut stmt = conn.prepare("SELECT kind FROM notification_baselines")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

const NOTICE_COLUMNS: &str = "event_key, kind, node, subject, wanted, matter, created_at, read_at, settled_at, desktop_group, desktop_at";

fn notice_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Notice> {
    let node: Option<Vec<u8>> = row.get(2)?;
    Ok(Notice {
        key: row.get(0)?,
        kind: row.get(1)?,
        node: node.map(|b| blob_to_uuid(&b)).transpose().map_err(|e| rusqlite::Error::InvalidParameterName(e.to_string()))?,
        subject: row.get(3)?,
        wanted: row.get(4)?,
        matter: row.get(5)?,
        created_at: row.get(6)?,
        read_at: row.get(7)?,
        settled_at: row.get(8)?,
        desktop_group: row.get(9)?,
        desktop_at: row.get(10)?,
    })
}

/// Every notice, newest first.
pub fn notices(conn: &Connection) -> Result<Vec<Notice>> {
    let mut stmt = conn.prepare(&format!("SELECT {NOTICE_COLUMNS} FROM notices ORDER BY created_at DESC, event_key"))?;
    let rows = stmt.query_map([], notice_of)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The open episode of each matter: its event key.
pub fn matters(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let mut stmt = conn.prepare("SELECT matter, event_key FROM notification_matters")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The tasks muted for every kind of notice.
pub fn muted_nodes(conn: &Connection) -> Result<std::collections::BTreeSet<Uuid>> {
    let mut stmt = conn.prepare("SELECT node FROM notification_muted")?;
    let rows = stmt.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
    rows.map(|row| blob_to_uuid(&row?)).collect()
}

/// How many times each palette command has been run.
pub fn command_uses(conn: &Connection) -> Result<BTreeMap<String, u32>> {
    let mut stmt = conn.prepare("SELECT command, uses FROM command_uses ORDER BY command")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (command, uses) = row?;
        out.insert(command, u32::try_from(uses).unwrap_or(u32::MAX));
    }
    Ok(out)
}

fn add_command_uses<'a>(conn: &Connection, uses: impl IntoIterator<Item = (&'a String, &'a u32)>) -> Result<()> {
    for (command, count) in uses {
        ensure!(!command.trim().is_empty(), "a command use needs a command");
        conn.execute(
            "INSERT INTO command_uses (command, uses) VALUES (?1, ?2)
             ON CONFLICT(command) DO UPDATE SET uses = MIN(uses + excluded.uses, 4294967295)",
            params![command, i64::from(*count)],
        )?;
    }
    Ok(())
}

pub fn command_keys(conn: &Connection) -> Result<CommandKeys> {
    let mut stmt = conn.prepare("SELECT command, key, primary_key, alt, shift FROM command_keys ORDER BY command")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?, row.get::<_, bool>(3)?, row.get::<_, bool>(4)?))
    })?;
    let mut out = CommandKeys::default();
    for row in rows {
        let (command, key, primary, alt, shift) = row?;
        let mut chars = key.chars();
        let (Some(key), None) = (chars.next(), chars.next()) else {
            bail!("the shortcut of {command} is {key:?}, which is not one key");
        };
        out.keys.insert(command, Key { key, primary, alt, shift });
    }
    Ok(out)
}

fn write_notifications(conn: &Connection, prefs: &Notifications, at: i64) -> Result<()> {
    prefs.check()?;
    conn.execute("DELETE FROM notification_kinds", [])?;
    for (kind, delivery) in &prefs.kinds {
        conn.execute("INSERT INTO notification_kinds (kind, delivery) VALUES (?1, ?2)", params![kind, delivery.as_str()])?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO notification_settings
            (id, only_when_away, sound, badge, group_secs, quiet, quiet_from, quiet_to, updated_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![prefs.only_when_away, prefs.sound, prefs.badge, prefs.group_secs, prefs.quiet, prefs.quiet_from, prefs.quiet_to, at],
    )?;
    Ok(())
}

fn write_command_keys(conn: &Connection, keys: &CommandKeys) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for (command, key) in &keys.keys {
        ensure!(!command.trim().is_empty(), "a shortcut needs a command");
        ensure!(key.primary || key.alt, "a shortcut needs the command key or Alt, so it never takes typing");
        ensure!(seen.insert(*key), "two commands cannot have the same shortcut ({command} repeats one)");
    }
    conn.execute("DELETE FROM command_keys", [])?;
    for (command, key) in &keys.keys {
        conn.execute(
            "INSERT INTO command_keys (command, key, primary_key, alt, shift) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![command, key.key.to_string(), key.primary, key.alt, key.shift],
        )?;
    }
    Ok(())
}

fn mark_imported(conn: &Connection, name: &str, at: i64) -> Result<()> {
    ensure!(!imported(conn, name)?, "the {name} file was already taken in; it is not read again");
    conn.execute("INSERT INTO machine_settings_imported (name, at) VALUES (?1, ?2)", params![name, at])?;
    Ok(())
}

/// Apply `op` as `actor`. These are the user's: an agent session cannot change them.
pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    if let Op::RecordDelivered { kind, keys, outcome, baseline, at } = op {
        ensure!(KINDS.iter().any(|k| k.key == kind), "{kind} is not a kind of event");
        ensure!(outcome == "delivered" || outcome == "baseline", "{outcome} is not a delivery outcome");
        for key in keys {
            conn.execute(
                "INSERT OR IGNORE INTO notification_delivered (event_key, kind, outcome, at) VALUES (?1, ?2, ?3, ?4)",
                params![key, kind, outcome, at],
            )?;
        }
        if *baseline {
            conn.execute("INSERT OR IGNORE INTO notification_baselines (kind, at) VALUES (?1, ?2)", params![kind, at])?;
        }
        return Ok(serde_json::Value::Null);
    }
    match op {
        Op::AddNotices { notices } => {
            for n in notices {
                ensure!(KINDS.iter().any(|k| k.key == n.kind), "{} is not a kind of event", n.kind);
                conn.execute(
                    "INSERT OR IGNORE INTO notices (event_key, kind, node, subject, wanted, matter, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![n.key, n.kind, n.node.map(uuid_to_blob), n.subject, n.wanted, n.matter, n.at],
                )?;
            }
            return Ok(serde_json::Value::Null);
        }
        Op::NoticesDelivered { keys, group, at } => {
            for key in keys {
                conn.execute(
                    "UPDATE notices SET desktop_group = ?2, desktop_at = ?3 WHERE event_key = ?1",
                    params![key, group, at],
                )?;
            }
            return Ok(serde_json::Value::Null);
        }
        Op::SettleNotices { keys, at } => {
            for key in keys {
                conn.execute("UPDATE notices SET settled_at = ?2 WHERE event_key = ?1 AND settled_at IS NULL", params![key, at])?;
            }
            return Ok(serde_json::Value::Null);
        }
        Op::RecordTest { id, error, at } => {
            let found = conn.execute(
                "UPDATE notification_tests SET done_at = ?2, error = ?3 WHERE id = ?1 AND done_at IS NULL",
                params![id, at, error],
            )?;
            ensure!(found > 0, "there is no unanswered test notification {id}");
            return Ok(serde_json::Value::Null);
        }
        Op::SetMatters { opened, closed, at } => {
            for (matter, key) in opened {
                conn.execute("INSERT OR REPLACE INTO notification_matters (matter, event_key, at) VALUES (?1, ?2, ?3)", params![matter, key, at])?;
            }
            for matter in closed {
                conn.execute("DELETE FROM notification_matters WHERE matter = ?1", [matter])?;
            }
            return Ok(serde_json::Value::Null);
        }
        _ => {}
    }
    if crate::conversation::actor_conversation(actor).is_some()
        || crate::conversation::agent_actor_conversation(actor).is_some()
    {
        bail!("notification choices and command shortcuts are the user's; an agent session cannot change them");
    }
    match op {
        Op::PutNotifications { prefs, at } => write_notifications(conn, prefs, *at)?,
        Op::PutCommandKeys { keys } => write_command_keys(conn, keys)?,
        Op::ImportNotifications { prefs, at } => {
            mark_imported(conn, IMPORT_NOTIFICATIONS, *at)?;
            if let Some(prefs) = prefs {
                write_notifications(conn, prefs, *at)?;
            }
        }
        Op::ImportCommandKeys { keys, at } => {
            mark_imported(conn, IMPORT_COMMAND_KEYS, *at)?;
            if let Some(keys) = keys {
                write_command_keys(conn, keys)?;
            }
        }
        Op::AddCommandUses { uses } => add_command_uses(conn, uses.iter().map(|(c, n)| (c, n)))?,
        Op::ImportCommandUses { uses, at } => {
            mark_imported(conn, IMPORT_COMMAND_USES, *at)?;
            if let Some(uses) = uses {
                add_command_uses(conn, uses)?;
            }
        }
        Op::ReadNotices { keys, all, at } => {
            if *all {
                conn.execute("UPDATE notices SET read_at = ?1 WHERE read_at IS NULL", [at])?;
            }
            for key in keys {
                let found = conn.execute("UPDATE notices SET read_at = COALESCE(read_at, ?2) WHERE event_key = ?1", params![key, at])?;
                ensure!(found > 0, "there is no notice {key}");
            }
        }
        Op::RequestTest { at } => {
            // One at a time: a second ask while one waits is the same ask.
            let waiting: i64 = conn.query_row("SELECT COUNT(*) FROM notification_tests WHERE done_at IS NULL", [], |r| r.get(0))?;
            if waiting == 0 {
                conn.execute("INSERT INTO notification_tests (requested_at) VALUES (?1)", [at])?;
            }
        }
        Op::Mute { node, muted, at } => {
            if *muted {
                conn.execute("INSERT OR REPLACE INTO notification_muted (node, at) VALUES (?1, ?2)", params![uuid_to_blob(*node), at])?;
            } else {
                conn.execute("DELETE FROM notification_muted WHERE node = ?1", [uuid_to_blob(*node)])?;
            }
        }
        Op::RecordSecretChange { field, change, at } => {
            ensure!(!field.trim().is_empty(), "a secret change names its field");
            ensure!(change == "set" || change == "removed", "{change} is not a secret change");
            conn.execute("INSERT INTO secret_changes (field, change, at) VALUES (?1, ?2, ?3)", params![field.trim(), change, at])?;
        }
        Op::RecordDelivered { .. } | Op::AddNotices { .. } | Op::NoticesDelivered { .. } | Op::SettleNotices { .. } | Op::SetMatters { .. } | Op::RecordTest { .. } => {
            unreachable!("handled above")
        }
    }
    Ok(serde_json::Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(CREATE_TABLES).unwrap();
        conn
    }

    #[test]
    fn a_test_notification_is_asked_once_and_answered_once() {
        let conn = conn();
        assert!(latest_test(&conn).unwrap().is_none());
        run_op(&conn, "user", &Op::RequestTest { at: 1 }).unwrap();
        run_op(&conn, "user", &Op::RequestTest { at: 2 }).unwrap();
        let waiting = pending_tests(&conn).unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].requested_at, 1);
        let id = waiting[0].id;
        run_op(&conn, "tod-agentd", &Op::RecordTest { id, error: Some("no notifier".into()), at: 3 }).unwrap();
        assert!(pending_tests(&conn).unwrap().is_empty());
        let done = latest_test(&conn).unwrap().unwrap();
        assert_eq!((done.done_at, done.error.as_deref()), (Some(3), Some("no notifier")));
        assert!(run_op(&conn, "tod-agentd", &Op::RecordTest { id, error: None, at: 4 }).is_err());
        // Once answered, a new ask is a new test.
        run_op(&conn, "user", &Op::RequestTest { at: 5 }).unwrap();
        assert_eq!(pending_tests(&conn).unwrap().len(), 1);
        // An agent session cannot ask the daemon to notify the user.
        assert!(run_op(&conn, "conversation:00000000-0000-0000-0000-000000000000", &Op::RequestTest { at: 6 }).is_err());
    }

    #[test]
    fn notifications_start_at_their_defaults_and_a_choice_is_kept() {
        let conn = conn();
        assert_eq!(notifications(&conn).unwrap(), Notifications::default());
        assert_eq!(Notifications::default().delivery("decision"), Delivery::Desktop);
        assert_eq!(Notifications::default().delivery("suggest"), Delivery::Off);
        let mut prefs = Notifications::default();
        prefs.sound = true;
        prefs.kinds.insert("review".into(), Delivery::Desktop);
        run_op(&conn, "user", &Op::PutNotifications { prefs: prefs.clone(), at: 1 }).unwrap();
        assert_eq!(notifications(&conn).unwrap(), prefs);
        prefs.kinds.clear();
        run_op(&conn, "user", &Op::PutNotifications { prefs: prefs.clone(), at: 2 }).unwrap();
        assert_eq!(notifications(&conn).unwrap(), prefs);
        prefs.kinds.insert("phone".into(), Delivery::Off);
        assert!(run_op(&conn, "user", &Op::PutNotifications { prefs, at: 3 }).is_err());
    }

    #[test]
    fn command_keys_round_trip_and_a_repeat_or_bare_key_is_refused() {
        let conn = conn();
        let key = Key { key: 'j', primary: true, alt: true, shift: false };
        let mut keys = CommandKeys::default();
        keys.keys.insert("pin".into(), key);
        run_op(&conn, "user", &Op::PutCommandKeys { keys: keys.clone() }).unwrap();
        assert_eq!(command_keys(&conn).unwrap(), keys);
        keys.keys.insert("pause".into(), key);
        assert!(run_op(&conn, "user", &Op::PutCommandKeys { keys }).is_err());
        let bare = CommandKeys { keys: BTreeMap::from([("pin".to_string(), Key { key: 'j', primary: false, alt: false, shift: true })]) };
        assert!(run_op(&conn, "user", &Op::PutCommandKeys { keys: bare }).is_err());
        assert_eq!(command_keys(&conn).unwrap().keys.len(), 1, "a refused write changes nothing");
    }

    #[test]
    fn a_file_is_imported_once_even_when_there_was_none() {
        let conn = conn();
        assert!(!imported(&conn, IMPORT_NOTIFICATIONS).unwrap());
        let mut prefs = Notifications::default();
        prefs.badge = false;
        run_op(&conn, "user", &Op::ImportNotifications { prefs: Some(prefs.clone()), at: 1 }).unwrap();
        assert!(imported(&conn, IMPORT_NOTIFICATIONS).unwrap());
        assert_eq!(notifications(&conn).unwrap(), prefs);
        assert!(run_op(&conn, "user", &Op::ImportNotifications { prefs: None, at: 2 }).is_err());
        run_op(&conn, "user", &Op::ImportCommandKeys { keys: None, at: 3 }).unwrap();
        assert!(imported(&conn, IMPORT_COMMAND_KEYS).unwrap());
        assert!(command_keys(&conn).unwrap().keys.is_empty());
    }

    #[test]
    fn command_uses_add_up_and_an_old_state_file_is_taken_in_once() {
        let conn = conn();
        assert!(command_uses(&conn).unwrap().is_empty());
        let old = BTreeMap::from([("pin".to_string(), 3u32), ("pause".to_string(), 1)]);
        run_op(&conn, "user", &Op::ImportCommandUses { uses: Some(old), at: 1 }).unwrap();
        assert!(imported(&conn, IMPORT_COMMAND_USES).unwrap());
        assert!(run_op(&conn, "user", &Op::ImportCommandUses { uses: None, at: 2 }).is_err());
        run_op(&conn, "user", &Op::AddCommandUses { uses: vec![("pin".into(), 2), ("resume".into(), 1)] }).unwrap();
        run_op(&conn, "user", &Op::AddCommandUses { uses: vec![("pin".into(), 1)] }).unwrap();
        let counts = command_uses(&conn).unwrap();
        assert_eq!((counts["pin"], counts["pause"], counts["resume"]), (6, 1, 1));
        assert!(run_op(&conn, "user", &Op::AddCommandUses { uses: vec![(" ".into(), 1)] }).is_err());
        assert!(run_op(&conn, "conversation:00000000-0000-0000-0000-000000000000", &Op::AddCommandUses { uses: vec![("pin".into(), 1)] }).is_err());
    }

    fn new_notice(key: &str, node: Option<Uuid>) -> NewNotice {
        NewNotice { key: key.into(), kind: "decision".into(), node, subject: "Task".into(), wanted: "Asks".into(), matter: String::new(), at: 5 }
    }

    #[test]
    fn a_notice_is_added_once_read_and_settled_and_a_task_is_muted_and_unmuted() {
        let conn = conn();
        let node = Uuid::new_v4();
        let add = Op::AddNotices { notices: vec![new_notice("a", Some(node)), new_notice("b", None)] };
        run_op(&conn, ACTOR_DAEMON, &add).unwrap();
        run_op(&conn, ACTOR_DAEMON, &add).unwrap();
        assert_eq!(notices(&conn).unwrap().len(), 2, "the same event is one notice");
        run_op(&conn, "user", &Op::ReadNotices { keys: vec!["a".into()], all: false, at: 6 }).unwrap();
        run_op(&conn, ACTOR_DAEMON, &Op::NoticesDelivered { keys: vec!["a".into()], group: "g".into(), at: 7 }).unwrap();
        run_op(&conn, ACTOR_DAEMON, &Op::SettleNotices { keys: vec!["a".into()], at: 8 }).unwrap();
        let all = notices(&conn).unwrap();
        let a = all.iter().find(|n| n.key == "a").unwrap();
        assert_eq!((a.read_at, a.settled_at, a.desktop_group.as_deref(), a.node), (Some(6), Some(8), Some("g"), Some(node)));
        assert!(all.iter().find(|n| n.key == "b").unwrap().read_at.is_none());
        run_op(&conn, "user", &Op::ReadNotices { keys: vec![], all: true, at: 9 }).unwrap();
        assert!(notices(&conn).unwrap().iter().all(|n| n.read_at.is_some()));
        assert!(run_op(&conn, "user", &Op::ReadNotices { keys: vec!["nope".into()], all: false, at: 9 }).is_err());

        run_op(&conn, "user", &Op::Mute { node, muted: true, at: 1 }).unwrap();
        assert_eq!(muted_nodes(&conn).unwrap(), [node].into());
        run_op(&conn, "user", &Op::Mute { node, muted: false, at: 2 }).unwrap();
        assert!(muted_nodes(&conn).unwrap().is_empty());
        let agent = format!("conversation:{}", Uuid::new_v4());
        assert!(run_op(&conn, &agent, &Op::Mute { node, muted: true, at: 3 }).is_err(), "muting is the user's");
        assert!(run_op(&conn, &agent, &Op::ReadNotices { keys: vec![], all: true, at: 3 }).is_err());
    }

    #[test]
    fn a_secret_change_is_recorded_without_a_value() {
        let conn = conn();
        run_op(&conn, "user", &Op::RecordSecretChange { field: "GitHub token for acme/*".into(), change: "set".into(), at: 1 }).unwrap();
        run_op(&conn, "user", &Op::RecordSecretChange { field: "Linear".into(), change: "removed".into(), at: 2 }).unwrap();
        let all = secret_changes(&conn, 10).unwrap();
        assert_eq!(all.iter().map(|c| (c.field.as_str(), c.change.as_str())).collect::<Vec<_>>(), [("Linear", "removed"), ("GitHub token for acme/*", "set")]);
        assert_eq!(secret_change(&conn, all[0].id).unwrap().unwrap(), all[0]);
        assert!(run_op(&conn, "user", &Op::RecordSecretChange { field: "x".into(), change: "read".into(), at: 3 }).is_err());
        assert!(run_op(&conn, "user", &Op::RecordSecretChange { field: " ".into(), change: "set".into(), at: 3 }).is_err());
        let agent = format!("conversation:{}", Uuid::new_v4());
        assert!(run_op(&conn, &agent, &Op::RecordSecretChange { field: "x".into(), change: "set".into(), at: 3 }).is_err());
    }

    #[test]
    fn an_agent_session_cannot_write() {
        let conn = conn();
        let actor = format!("conversation:{}", uuid::Uuid::new_v4());
        assert!(run_op(&conn, &actor, &Op::PutCommandKeys { keys: CommandKeys::default() }).is_err());
    }
}
