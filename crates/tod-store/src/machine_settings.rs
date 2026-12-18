//! The choices the ZGX app keeps for this machine, in `tod.db` so the app,
//! `tod-agentd` (which will deliver notifications) and `tod-cli` read the same
//! ones: what tod tells the user about and how (`doc/redesign/settings.md`,
//! REQ-NOTIFY-01), and the shortcuts given to palette commands (REQ-KEYS-01).
//!
//! Machine-local: not synced, with no schema version, and not journaled (no
//! `journey_changes` trigger) because they arrange this machine's windows and
//! alerts and name no node (the delivered log names events by key, only so this
//! machine never tells the user the same thing twice). Only the user writes them; an agent session is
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
    /// The daemon's own record (not the user's choice): these events were
    /// told (`delivered`) or only noted (`baseline`), once each. A kind's
    /// baseline is recorded with its first batch.
    RecordDelivered { kind: String, keys: Vec<String>, outcome: String, baseline: bool, at: i64 },
}

pub const IMPORT_NOTIFICATIONS: &str = "notifications";
pub const IMPORT_COMMAND_KEYS: &str = "command_keys";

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
        Op::RecordDelivered { .. } => unreachable!("handled above"),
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
    fn an_agent_session_cannot_write() {
        let conn = conn();
        let actor = format!("conversation:{}", uuid::Uuid::new_v4());
        assert!(run_op(&conn, &actor, &Op::PutCommandKeys { keys: CommandKeys::default() }).is_err());
    }
}
