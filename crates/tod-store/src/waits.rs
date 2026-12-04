//! Waits: what an autonomous node is waiting on between sessions
//! (`doc/cloud-sandboxes/autonomous-nodes.md`, "The supervisor and waiting").
//!
//! An agent never waits inside a session: it records a wait through
//! `tod-cli wait` and ends its turn. Its supervisor then schedules a wake for
//! the wait's [`Wait::due_at`] (`tod_core::scheduler`) and lets the sandbox
//! sleep. A wake is only a poke: the supervisor asks this table what the
//! node is waiting on and decides for itself whether it is satisfied.
//!
//! # Kinds
//!
//! | kind    | `match_spec`                         | `due_at`                         |
//! |---------|--------------------------------------|----------------------------------|
//! | `until` | empty                                | the time itself                  |
//! | `event` | `<source>:<match>`, e.g. `github:pr 123 checks` | the deadline (give up / check directly) |
//! | `check` | a shell command; exit 0 = satisfied  | the next check (`every_secs` apart, the caller may back off) |
//!
//! # States
//!
//! `pending` → `satisfied` | `cancelled` | `expired`. Only `pending` waits
//! are live; the others are kept as history. Times are milliseconds since
//! the epoch.
//!
//! # API (for the supervisor)
//!
//! - [`WaitRepo::create`] records one (writes go through
//!   `InterviewCommand::RecordWait` / `SetWaitState` / `RescheduleWait` so
//!   they take the same mutation path as every other agent write).
//! - [`WaitRepo::list_pending_for_node`], [`WaitRepo::next_due`] — what the
//!   node waits on and when to wake it.
//! - [`WaitRepo::due`] — every pending wait whose time has come.
//! - [`WaitRepo::set_state`], [`WaitRepo::reschedule`].
//! - [`parse_duration`] / [`parse_time`] — the `tod-cli wait` time syntax.

use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

pub const KIND_UNTIL: &str = "until";
pub const KIND_EVENT: &str = "event";
pub const KIND_CHECK: &str = "check";
pub const KINDS: [&str; 3] = [KIND_UNTIL, KIND_EVENT, KIND_CHECK];

pub const WAIT_PENDING: &str = "pending";
pub const WAIT_SATISFIED: &str = "satisfied";
pub const WAIT_CANCELLED: &str = "cancelled";
pub const WAIT_EXPIRED: &str = "expired";
pub const WAIT_STATES: [&str; 4] = [WAIT_PENDING, WAIT_SATISFIED, WAIT_CANCELLED, WAIT_EXPIRED];

/// An event wait with no `--deadline` gives up (or checks directly) after this.
pub const DEFAULT_EVENT_DEADLINE_SECS: i64 = 24 * 60 * 60;

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS waits (
        id          BLOB PRIMARY KEY NOT NULL,
        node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        kind        TEXT NOT NULL CHECK (kind IN ('until','event','check')),
        match_spec  TEXT NOT NULL DEFAULT '',
        every_secs  INTEGER,
        due_at      INTEGER NOT NULL,
        state       TEXT NOT NULL DEFAULT 'pending'
                        CHECK (state IN ('pending','satisfied','cancelled','expired')),
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL,
        detail      TEXT,
        attempt      INTEGER NOT NULL DEFAULT 0,
        max_attempts INTEGER,
        last_error   TEXT,
        stay         INTEGER
    );
    CREATE INDEX IF NOT EXISTS idx_waits_node ON waits(node_id, state, due_at);
    CREATE INDEX IF NOT EXISTS idx_waits_due ON waits(state, due_at);
";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Wait {
    pub id: Uuid,
    pub node_id: Uuid,
    pub kind: String,
    pub match_spec: String,
    pub every_secs: Option<i64>,
    /// The time, the deadline, or the next check (ms).
    pub due_at: i64,
    pub state: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// What the wait is for, in words, as of the look that recorded it (for
    /// a GitHub wait, where each linked pull request stands).
    #[serde(default)]
    pub detail: Option<String>,
    /// How many looks in a row have failed (0 once one succeeds: a new wait
    /// replaces this one then).
    #[serde(default)]
    pub attempt: u32,
    /// Failed looks allowed before the user is told; set by the first failure.
    #[serde(default)]
    pub max_attempts: Option<u32>,
    /// Why the last look failed, until a look succeeds.
    #[serde(default)]
    pub last_error: Option<String>,
    /// The lifecycle stay the wait was recorded in: when the node entered
    /// its state (`node_lifecycle.updated_at`, which a move to another state
    /// changes and a repeat of the same state does not), schema v88. The wait
    /// belongs to that stay and ends with it ([`sweep`]). `None` for a wait
    /// recorded before v88, or on a node with no lifecycle.
    #[serde(default)]
    pub stay: Option<i64>,
}

/// What a wait does when its time comes and nobody has served it: the
/// give-up behaviour every wait kind names ([`GiveUp::for_kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveUp {
    /// `until`: the time is the whole wait. At it the node is woken and the
    /// wait is satisfied; one that is not served is a fault shown to the
    /// user (`tod_core::next_actor`), but is never expired on its own (the
    /// usage-limit wait outlives any state).
    WakeAtTime,
    /// `event`: the deadline is the next look. The scheduler wakes the node
    /// (or the orchestrator's gate looks) and reads the source directly. A
    /// look nobody serves is a fault shown to the user, and the wait expires
    /// ([`expire_overdue`]).
    LookAtDeadline,
    /// `check`: its command runs again every `every_secs`. A check nobody
    /// runs is a fault shown to the user, and the wait expires.
    RunAtInterval,
}

impl GiveUp {
    /// The give-up behaviour of a wait of `kind`; `None` for a kind that
    /// names none, which [`WaitRepo::create`] refuses.
    pub fn for_kind(kind: &str) -> Option<GiveUp> {
        match kind {
            KIND_UNTIL => Some(GiveUp::WakeAtTime),
            KIND_EVENT => Some(GiveUp::LookAtDeadline),
            KIND_CHECK => Some(GiveUp::RunAtInterval),
            _ => None,
        }
    }

    /// Whether a wait nobody serves is expired by [`expire_overdue`].
    pub fn expires_when_unserved(self) -> bool {
        !matches!(self, GiveUp::WakeAtTime)
    }

    /// Whether the wait ends with the lifecycle stay that recorded it.
    pub fn ends_with_stay(self) -> bool {
        !matches!(self, GiveUp::WakeAtTime)
    }
}

/// The `match_spec` of an `until` wait the autopilot records for its own run
/// ("come back at this time": files not ready, an agent quota, the pull
/// request being brought up to date). Unlike the usage-limit wait (an `until`
/// with no spec, which outlives any state) it belongs to the stay that
/// recorded it: it ends with the stay ([`cancel_for_node`], [`sweep`]) and
/// when the same node records its next one ([`WaitRepo::create`]).
pub const SPEC_AUTOPILOT_UNTIL: &str = "autopilot";

/// The shortest a wait may be past due before it is a fault.
pub const OVERDUE_MIN_GRACE_MS: i64 = 2 * 60 * 1000;
/// The longest a wait that a scheduler serves may be past due before it is a
/// fault, whatever its interval (an orchestrator restart, a slow wake).
pub const OVERDUE_MAX_GRACE_MS: i64 = 60 * 60 * 1000;
/// A wait on a node nothing schedules has no one to wake it: past due by this
/// much it is a fault.
pub const UNSERVED_GRACE_MS: i64 = 10 * 60 * 1000;

impl Wait {
    /// An `until` wait the autopilot recorded for its own run
    /// ([`SPEC_AUTOPILOT_UNTIL`]), as opposed to the usage-limit wait or an
    /// agent's `tod-cli wait --until`. Rows recorded before the marker have
    /// an empty spec and always a `detail` (the autopilot says what it waits
    /// for; the other two never do), which is the only place `detail` is
    /// read for this.
    pub fn is_autopilot_until(&self) -> bool {
        self.kind == KIND_UNTIL
            && (self.match_spec == SPEC_AUTOPILOT_UNTIL || (self.match_spec.is_empty() && self.detail.is_some()))
    }

    /// Whether the wait ends with the lifecycle stay that recorded it.
    pub fn ends_with_stay(&self) -> bool {
        self.is_autopilot_until() || GiveUp::for_kind(&self.kind).is_some_and(GiveUp::ends_with_stay)
    }

    /// The looks have failed as often as they may, or failed in a way asking
    /// again cannot fix: the user has to act.
    pub fn exhausted(&self) -> bool {
        self.last_error.is_some() && self.max_attempts.is_some_and(|max| self.attempt >= max)
    }

    /// The one answer to "is this wait past due, and nobody came": how many
    /// ms past its time it is once past the grace, else `None`. A past-due
    /// wait is a fault (the user's), never something others will resolve.
    /// `scheduled` is whether a scheduler serves the node (a cloud node's
    /// wake comes from the orchestrator): its grace is two of the wait's own
    /// intervals (the gap between the last look and the next, which a poller
    /// keeps), within [`OVERDUE_MIN_GRACE_MS`]..[`OVERDUE_MAX_GRACE_MS`];
    /// otherwise it is [`UNSERVED_GRACE_MS`].
    pub fn expired_by(&self, now_ms: i64, scheduled: bool) -> Option<i64> {
        let late = now_ms - self.due_at;
        let grace = if scheduled {
            let interval = (self.due_at - self.updated_at).max(0);
            (2 * interval).clamp(OVERDUE_MIN_GRACE_MS, OVERDUE_MAX_GRACE_MS)
        } else {
            UNSERVED_GRACE_MS
        };
        (late > grace).then_some(late)
    }
}

/// Failed looks in a row allowed before the user is told.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 5;

/// What `tod-cli wait` submits.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NewWait {
    pub kind: String,
    #[serde(default)]
    pub match_spec: String,
    #[serde(default)]
    pub every_secs: Option<i64>,
    pub due_at: i64,
    #[serde(default)]
    pub detail: Option<String>,
}

impl NewWait {
    /// This wait, with `detail` saying what it is for.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// The autopilot's own `until` wait ([`SPEC_AUTOPILOT_UNTIL`]).
    pub fn autopilot_until(at_ms: i64, detail: impl Into<String>) -> Self {
        Self {
            kind: KIND_UNTIL.into(),
            match_spec: SPEC_AUTOPILOT_UNTIL.into(),
            every_secs: None,
            due_at: at_ms,
            detail: Some(detail.into()),
        }
    }

    pub fn until(at_ms: i64) -> Self {
        Self { kind: KIND_UNTIL.into(), match_spec: String::new(), every_secs: None, due_at: at_ms, detail: None }
    }
    pub fn event(spec: impl Into<String>, deadline_ms: i64) -> Self {
        Self { kind: KIND_EVENT.into(), match_spec: spec.into(), every_secs: None, due_at: deadline_ms, detail: None }
    }
    pub fn check(command: impl Into<String>, every_secs: i64, now_ms: i64) -> Self {
        Self {
            kind: KIND_CHECK.into(),
            match_spec: command.into(),
            every_secs: Some(every_secs),
            due_at: now_ms + every_secs * 1000,
            detail: None,
        }
    }
}

const COLUMNS: &str =
    "id, node_id, kind, match_spec, every_secs, due_at, state, created_at, updated_at, detail, stay";

/// What is read back: [`COLUMNS`] and the retry columns.
const SELECT_COLUMNS: &str =
    "id, node_id, kind, match_spec, every_secs, due_at, state, created_at, updated_at, detail, \
     stay, attempt, max_attempts, last_error";

/// The retry columns: `attempt`, `max_attempts`, `last_error` (idempotent).
pub fn add_retry(conn: &Connection) -> Result<()> {
    for (name, ddl) in [
        ("attempt", "ALTER TABLE waits ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0"),
        ("max_attempts", "ALTER TABLE waits ADD COLUMN max_attempts INTEGER"),
        ("last_error", "ALTER TABLE waits ADD COLUMN last_error TEXT"),
    ] {
        let has = conn
            .prepare("SELECT 1 FROM pragma_table_info('waits') WHERE name = ?1")?
            .exists([name])?;
        if !has {
            conn.execute_batch(ddl)?;
        }
    }
    Ok(())
}

/// The `stay` column (schema v88, idempotent): the lifecycle stay a wait was
/// recorded in. Waits already pending when it is added have none, and are
/// ended by their spec's family instead ([`spec_states`]).
pub fn add_stay(conn: &Connection) -> Result<()> {
    let has = conn.prepare("SELECT 1 FROM pragma_table_info('waits') WHERE name = 'stay'")?.exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE waits ADD COLUMN stay INTEGER")?;
    }
    Ok(())
}

/// The node's current lifecycle stay (when it entered its state), if it has
/// a lifecycle.
pub fn current_stay(conn: &Connection, node: Uuid) -> Result<Option<i64>> {
    let has = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'node_lifecycle'")?
        .exists([])?;
    if !has {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT updated_at FROM node_lifecycle WHERE node_id = ?1", [uuid_to_blob(node)], |r| r.get(0))
        .optional()?)
}

/// The `detail` column (idempotent).
pub fn add_detail(conn: &Connection) -> Result<()> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('waits') WHERE name = 'detail'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE waits ADD COLUMN detail TEXT")?;
    }
    Ok(())
}

fn row_to_wait(row: &Row<'_>) -> rusqlite::Result<Wait> {
    Ok(Wait {
        id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
        node_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
        kind: row.get(2)?,
        match_spec: row.get(3)?,
        every_secs: row.get(4)?,
        due_at: row.get(5)?,
        state: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        detail: row.get(9)?,
        stay: row.get(10)?,
        attempt: row.get(11)?,
        max_attempts: row.get(12)?,
        last_error: row.get(13)?,
    })
}

pub struct WaitRepo<'a> {
    conn: &'a Connection,
}

impl<'a> WaitRepo<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Record a pending wait on `node_id`.
    pub fn create(&self, node_id: Uuid, wait: &NewWait) -> Result<Wait> {
        if !KINDS.contains(&wait.kind.as_str()) {
            bail!("unknown wait kind `{}` (expected {})", wait.kind, KINDS.join("|"));
        }
        let normalised = if wait.kind == KIND_EVENT { normalize_spec(&wait.match_spec) } else { wait.match_spec.trim().to_string() };
        let spec = normalised.as_str();
        match wait.kind.as_str() {
            KIND_EVENT if !wait.match_spec.contains(':') => {
                bail!("an event wait needs `<source>:<match>` (got `{spec}`)")
            }
            KIND_CHECK if spec.is_empty() => bail!("a check wait needs a command"),
            KIND_CHECK if wait.every_secs.is_none_or(|s| s <= 0) => {
                bail!("a check wait needs a positive interval")
            }
            _ => {}
        }
        let id = Uuid::new_v4();
        let now = now_ms();
        let stay = current_stay(self.conn, node_id)?;
        if wait.kind == KIND_UNTIL && spec == SPEC_AUTOPILOT_UNTIL {
            // The run is recording its next wait, so it ran again since the
            // last: those it left have been served.
            self.conn.execute(
                "UPDATE waits SET state = 'satisfied', updated_at = ?2
                 WHERE node_id = ?1 AND state = 'pending' AND kind = 'until'
                   AND (match_spec = ?3 OR (match_spec = '' AND detail IS NOT NULL))",
                params![uuid_to_blob(node_id), now, SPEC_AUTOPILOT_UNTIL],
            )?;
        }
        self.conn.execute(
            &format!("INSERT INTO waits ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?7, ?8, ?9)"),
            params![uuid_to_blob(id), uuid_to_blob(node_id), wait.kind, spec, wait.every_secs, wait.due_at, now, wait.detail, stay],
        )?;
        self.get(id)?.context("wait vanished after insert")
    }

    pub fn get(&self, id: Uuid) -> Result<Option<Wait>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {SELECT_COLUMNS} FROM waits WHERE id = ?1"), [uuid_to_blob(id)], row_to_wait)
            .optional()?)
    }

    /// A full id, or a unique prefix of its hex form (the 8 characters listings show).
    pub fn resolve(&self, raw: &str) -> Result<Uuid> {
        if let Ok(id) = Uuid::parse_str(raw.trim()) {
            return Ok(id);
        }
        let prefix = raw.trim().to_ascii_uppercase().replace('-', "");
        if prefix.is_empty() || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("`{raw}` is not a wait id");
        }
        let mut stmt = self.conn.prepare("SELECT id FROM waits WHERE hex(id) LIKE ?1 || '%'")?;
        let ids = stmt
            .query_map([&prefix], |r| blob_to_uuid_sql(&r.get::<_, Vec<u8>>(0)?))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        match ids.as_slice() {
            [id] => Ok(*id),
            [] => bail!("wait {raw} not found"),
            _ => bail!("wait id {raw} is ambiguous"),
        }
    }

    fn query(&self, where_: &str, params: impl rusqlite::Params) -> Result<Vec<Wait>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {SELECT_COLUMNS} FROM waits WHERE {where_} ORDER BY due_at, created_at"))?;
        Ok(stmt.query_map(params, row_to_wait)?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every wait on the node, soonest first, whatever its state.
    pub fn list_for_node(&self, node_id: Uuid) -> Result<Vec<Wait>> {
        self.query("node_id = ?1", [uuid_to_blob(node_id)])
    }

    /// The node's pending waits, soonest first.
    pub fn list_pending_for_node(&self, node_id: Uuid) -> Result<Vec<Wait>> {
        self.query("node_id = ?1 AND state = 'pending'", [uuid_to_blob(node_id)])
    }

    /// The pending waits of every node in `node_ids`, soonest first, in one
    /// query: for a list view over many nodes (`tod_core::next_actor`).
    pub fn list_pending_for_nodes(&self, node_ids: &[Uuid]) -> Result<Vec<Wait>> {
        if node_ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = node_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let params: Vec<Vec<u8>> = node_ids.iter().copied().map(uuid_to_blob).collect();
        self.query(
            &format!("state = 'pending' AND node_id IN ({placeholders})"),
            rusqlite::params_from_iter(params.iter()),
        )
    }

    /// When the node next needs waking: its soonest pending `due_at`.
    pub fn next_due(&self, node_id: Uuid) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MIN(due_at) FROM waits WHERE node_id = ?1 AND state = 'pending'",
            [uuid_to_blob(node_id)],
            |r| r.get(0),
        )?)
    }

    /// Every pending wait (any node) whose time is at or before `now_ms`.
    pub fn due(&self, now_ms: i64) -> Result<Vec<Wait>> {
        self.query("state = 'pending' AND due_at <= ?1", [now_ms])
    }

    /// Move a wait to `state`. Setting the state it already has is a no-op.
    pub fn set_state(&self, id: Uuid, state: &str) -> Result<()> {
        if !WAIT_STATES.contains(&state) {
            bail!("unknown wait state `{state}` (expected {})", WAIT_STATES.join("|"));
        }
        let n = self.conn.execute(
            "UPDATE waits SET state = ?2, updated_at = ?3 WHERE id = ?1 AND state != ?2",
            params![uuid_to_blob(id), state, now_ms()],
        )?;
        if n == 0 && self.get(id)?.is_none() {
            bail!("wait {id} not found");
        }
        Ok(())
    }

    /// Record that a look failed. With `retry_due_at` the failure is expected
    /// to pass: the wait counts the attempt and is due again then, until it
    /// has failed [`DEFAULT_MAX_ATTEMPTS`] times in a row. Without it, asking
    /// again cannot help (a rejected token, a missing pull request): the wait
    /// is exhausted at once. Either way the error stays on the wait until a
    /// look succeeds, so it is always visible (`tod_core::next_actor`).
    pub fn record_failure(&self, id: Uuid, error: &str, retry_due_at: Option<i64>) -> Result<Wait> {
        self.record_failure_with(id, error, retry_due_at, true)
    }

    /// [`Self::record_failure`], where `spend_attempt` false leaves the retry
    /// budget alone: a failure that is not the look's fault (GitHub's rate
    /// limit, with its reset known) is shown and waited out, never counted
    /// toward giving up.
    pub fn record_failure_with(&self, id: Uuid, error: &str, retry_due_at: Option<i64>, spend_attempt: bool) -> Result<Wait> {
        let wait = self.get(id)?.ok_or_else(|| anyhow::anyhow!("wait {id} not found"))?;
        if wait.state != WAIT_PENDING {
            bail!("wait {id} is {}, not pending", wait.state);
        }
        let max = wait.max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS);
        let attempt = match retry_due_at {
            Some(_) if !spend_attempt => wait.attempt.min(max.saturating_sub(1)),
            Some(_) => (wait.attempt + 1).min(max),
            None => max,
        };
        self.conn.execute(
            "UPDATE waits SET attempt = ?2, max_attempts = ?3, last_error = ?4,
                 due_at = COALESCE(?5, due_at), updated_at = ?6
             WHERE id = ?1",
            params![uuid_to_blob(id), attempt, max, error, retry_due_at, now_ms()],
        )?;
        Ok(self.get(id)?.expect("the wait was just updated"))
    }

    /// Set a pending wait's next time (a poll's next check, with backoff).
    pub fn reschedule(&self, id: Uuid, due_at: i64) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE waits SET due_at = ?2, updated_at = ?3 WHERE id = ?1 AND state = 'pending'",
            params![uuid_to_blob(id), due_at, now_ms()],
        )?;
        if n == 0 {
            bail!("wait {id} not found or not pending");
        }
        Ok(())
    }
}

/// The one spelling of an event wait's spec: words separated by `:` or
/// whitespace, joined by `:`, so `github:pr 2810 checks` (as agents write
/// it) is `github:pr:2810:checks` (as the supervisor writes it). Applied
/// where specs are written ([`WaitRepo::create`]) and wherever one is
/// matched, since rows written before it keep the space form.
pub fn normalize_spec(spec: &str) -> String {
    spec.split(|c: char| c == ':' || c.is_whitespace()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(":")
}

/// Who ends waits the lifecycle itself made moot (the start of their `detail`).
pub const LIFECYCLE_ACTOR: &str = "lifecycle";
/// How long past its deadline an event wait nobody serves waits before
/// [`expire_overdue`] ends it.
pub const EXPIRE_GRACE_MS: i64 = 6 * 60 * 60 * 1000;

fn has_waits_table(conn: &Connection) -> Result<bool> {
    Ok(conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'waits'")?.exists([])?)
}

/// Ends the node's pending `event` and `check` waits (GitHub's among them)
/// and the autopilot's own `until` waits ([`SPEC_AUTOPILOT_UNTIL`], and the
/// unmarked ones older rows hold) with `detail`: the state that recorded them
/// is over. Other `until` waits stay: the usage-limit path records one that
/// outlives any state (`tod_supervisor::usage_limit::record`; an `until` wait
/// with no spec and no detail).
/// Returns how many it ended.
pub fn cancel_for_node(conn: &Connection, node: Uuid, detail: &str) -> Result<usize> {
    if !has_waits_table(conn)? {
        return Ok(0);
    }
    Ok(conn.execute(
        "UPDATE waits SET state = 'cancelled', detail = ?2, updated_at = ?3
         WHERE node_id = ?1 AND state = 'pending'
           AND (kind IN ('event','check')
                OR (kind = 'until' AND (match_spec = ?4 OR (match_spec = '' AND detail IS NOT NULL))))",
        params![uuid_to_blob(node), format!("{LIFECYCLE_ACTOR}: {detail}"), now_ms(), SPEC_AUTOPILOT_UNTIL],
    )?)
}

/// A wait [`sweep`] or [`expire_overdue`] ended, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swept {
    pub wait_id: Uuid,
    pub node_id: Uuid,
    pub spec: String,
    pub reason: String,
}

fn end_wait(conn: &Connection, wait: &Wait, state: &str, reason: &str, now: i64) -> Result<Swept> {
    conn.execute(
        "UPDATE waits SET state = ?2, detail = ?3, updated_at = ?4 WHERE id = ?1 AND state = 'pending'",
        params![uuid_to_blob(wait.id), state, format!("{LIFECYCLE_ACTOR}: {reason}"), now],
    )?;
    Ok(Swept { wait_id: wait.id, node_id: wait.node_id, spec: wait.match_spec.clone(), reason: reason.to_string() })
}

/// The lifecycle states a GitHub wait `spec` can belong to, or `None` for a
/// spec of no family we know (left alone).
pub fn spec_states(spec: &str) -> Option<&'static [&'static str]> {
    let spec = normalize_spec(spec);
    if spec.starts_with("github:release:") {
        Some(&["merged"])
    } else if !spec.starts_with("github:pr:") {
        None
    } else if spec.ends_with(":ready_for_review") || spec.ends_with(":review_requested") {
        Some(&["pr_draft"])
    } else if spec.ends_with(":merged") {
        Some(&["approved"])
    } else if spec.contains(":bot-review:")
        || spec.ends_with(":bot-review")
        || spec.ends_with(":review")
        || spec.contains(":review:")
        || spec.ends_with(":checks")
    {
        Some(&["pr_draft", "pr_review"])
    } else {
        None
    }
}

/// The startup sweep: cancels pending waits that cannot be waited on any
/// more, each with a detail naming the rule: the node is `done`; the node is
/// a cloud node whose sandbox is lost (`lost_at` set); the lifecycle stay
/// that recorded the wait ([`Wait::stay`]) has ended; or an event wait's
/// spec family does not belong to the node's lifecycle state
/// ([`spec_states`]).
pub fn sweep(conn: &Connection, now: i64) -> Result<Vec<Swept>> {
    if !has_waits_table(conn)? {
        return Ok(Vec::new());
    }
    let pending = WaitRepo::new(conn).query(
        "state = 'pending' AND (kind IN ('event','check')
            OR (kind = 'until' AND (match_spec = ?1 OR (match_spec = '' AND detail IS NOT NULL))))",
        [SPEC_AUTOPILOT_UNTIL],
    )?;
    let mut ended = Vec::new();
    for (i, wait) in pending.iter().enumerate() {
        // An autopilot `until` is served by the run that records its next: a
        // later one on the node leaves this one nothing to wake for.
        let superseded = wait.is_autopilot_until()
            && pending[i + 1..].iter().any(|later| later.node_id == wait.node_id && later.is_autopilot_until());
        let state: Option<String> = conn
            .query_row("SELECT state FROM node_lifecycle WHERE node_id = ?1", [uuid_to_blob(wait.node_id)], |r| r.get(0))
            .optional()?;
        let lost = crate::cloud_nodes::get(conn, wait.node_id)?.is_some_and(|c| c.lost_at.is_some());
        let current_stay = current_stay(conn, wait.node_id)?;
        let reason = if state.as_deref() == Some("done") {
            Some("the node is done".to_string())
        } else if lost {
            Some("the node's sandbox is lost".to_string())
        } else if let (Some(recorded), Some(current)) = (wait.stay, current_stay)
            && recorded != current
            && wait.ends_with_stay()
        {
            // The wait was recorded in a stay that has ended: the node moved
            // on (or back) since, and the move that ended it did not reach
            // this copy of the database (a replica that synced late).
            Some(format!("the stay in {} that recorded it has ended", state.as_deref().unwrap_or("its state")))
        } else if superseded {
            Some("the run recorded a later wait".to_string())
        } else if let (Some(state), Some(allowed)) = (state.as_deref(), spec_states(&wait.match_spec)) {
            (wait.kind == KIND_EVENT && !allowed.contains(&state))
                .then(|| format!("a wait of {} does not belong to {state}", allowed.join("/")))
        } else {
            None
        };
        if let Some(reason) = reason {
            ended.push(end_wait(conn, wait, WAIT_CANCELLED, &reason, now)?);
        }
    }
    Ok(ended)
}

/// Marks `expired` every pending wait whose give-up behaviour expires it
/// ([`GiveUp::expires_when_unserved`]: `event` and `check`) more than `grace`
/// past its time on a node nothing serves: no live cloud supervisor
/// (`cloud_activity`) and no live lifecycle lease (`activity`) on it. A wake
/// that should have fired has not, so the wait would only block the node.
pub fn expire_overdue(conn: &Connection, now: i64, grace: i64) -> Result<Vec<Swept>> {
    if !has_waits_table(conn)? {
        return Ok(Vec::new());
    }
    let candidates = WaitRepo::new(conn)
        .query("state = 'pending' AND kind IN ('event','check') AND due_at + ?1 < ?2", params![grace, now])?;
    let mut ended = Vec::new();
    for wait in &candidates {
        let cloud_live = crate::cloud_activity::get(conn, wait.node_id)?.is_some_and(|b| b.is_live(now));
        let local_live = crate::activity::ActivityRepo::new(conn)
            .list_for_nodes(&[wait.node_id])?
            .iter()
            .any(|l| l.is_lifecycle() && l.is_live(now));
        if cloud_live || local_live {
            continue;
        }
        let reason = format!("due {}m ago and nothing was looking at it", (now - wait.due_at) / 60_000);
        ended.push(end_wait(conn, wait, WAIT_EXPIRED, &reason, now)?);
    }
    Ok(ended)
}

/// How long a wait that is no longer pending is kept as history before
/// [`prune_finished`] deletes it.
pub const FINISHED_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Deletes the waits that stopped being pending (satisfied, cancelled,
/// expired) more than `retention_ms` ago, by their `updated_at` (the time they
/// ended). Pending waits are never touched, and neither is a finished one
/// inside the window, so `tod-cli wait list --all` still shows recent history.
/// Run with every [`sweep`] (`InterviewCommand::SweepWaits`), the one place
/// every runner (the daemon, the app, the orchestrator's gate) passes through.
/// Returns how many were deleted.
pub fn prune_finished(conn: &Connection, now: i64, retention_ms: i64) -> Result<usize> {
    if !has_waits_table(conn)? {
        return Ok(0);
    }
    Ok(conn.execute("DELETE FROM waits WHERE state != 'pending' AND updated_at < ?1", [now - retention_ms])?)
}

/// `30s`, `5m`, `2h`, `1d`, or a bare number of seconds.
pub fn parse_duration(raw: &str) -> Result<i64> {
    let raw = raw.trim();
    let (digits, unit) = raw.split_at(raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len()));
    let n: i64 = digits.parse().with_context(|| format!("`{raw}` is not a duration (e.g. 30s, 5m, 2h, 1d)"))?;
    let mult = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => bail!("`{raw}` is not a duration (e.g. 30s, 5m, 2h, 1d)"),
    };
    if n <= 0 {
        bail!("a duration must be positive (got `{raw}`)");
    }
    Ok(n * mult)
}

/// An RFC 3339 time (`2026-09-27T09:00:00Z`) or a duration from `now_ms`
/// (`+2h` or `2h`). Returns milliseconds since the epoch.
pub fn parse_time(raw: &str, now_ms: i64) -> Result<i64> {
    let raw = raw.trim();
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Ok(t.timestamp_millis());
    }
    let rel = raw.strip_prefix('+').unwrap_or(raw);
    parse_duration(rel)
        .map(|s| now_ms + s * 1000)
        .with_context(|| format!("`{raw}` is neither an RFC 3339 time nor a duration like 2h"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (Connection, Uuid) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE nodes (id BLOB PRIMARY KEY);").unwrap();
        conn.execute_batch(CREATE_TABLE).unwrap();
        let node = Uuid::new_v4();
        conn.execute("INSERT INTO nodes VALUES (?1)", [uuid_to_blob(node)]).unwrap();
        (conn, node)
    }

    #[test]
    fn a_transient_failure_is_counted_and_retried_until_the_attempts_are_spent() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        let wait = repo.create(node, &NewWait::event("github:pr:read", 1_000)).unwrap();
        assert_eq!((wait.attempt, wait.max_attempts, wait.last_error.clone()), (0, None, None));
        assert!(!wait.exhausted());

        for attempt in 1..DEFAULT_MAX_ATTEMPTS {
            let w = repo.record_failure(wait.id, "GitHub is unavailable (HTTP 503)", Some(2_000 * attempt as i64)).unwrap();
            assert_eq!(w.attempt, attempt);
            assert_eq!(w.max_attempts, Some(DEFAULT_MAX_ATTEMPTS));
            assert_eq!(w.due_at, 2_000 * attempt as i64);
            assert!(!w.exhausted());
            assert_eq!(w.last_error.as_deref(), Some("GitHub is unavailable (HTTP 503)"));
        }
        let last = repo.record_failure(wait.id, "GitHub is unavailable (HTTP 503)", Some(99_000)).unwrap();
        assert!(last.exhausted());
        assert_eq!(last.state, WAIT_PENDING, "it stays, with its error, until a look succeeds");
    }

    #[test]
    fn a_failure_asking_again_cannot_fix_is_exhausted_at_once_and_keeps_its_time() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        let wait = repo.create(node, &NewWait::event("github:pr:read", 1_000)).unwrap();
        let w = repo.record_failure(wait.id, "GitHub rejected the token (HTTP 401)", None).unwrap();
        assert!(w.exhausted());
        assert_eq!(w.attempt, DEFAULT_MAX_ATTEMPTS);
        assert_eq!(w.due_at, 1_000);
    }

    #[test]
    fn only_a_pending_wait_can_record_a_failure() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        let wait = repo.create(node, &NewWait::event("github:pr:read", 1_000)).unwrap();
        repo.set_state(wait.id, WAIT_CANCELLED).unwrap();
        assert!(repo.record_failure(wait.id, "x", None).is_err());
        assert!(repo.record_failure(Uuid::new_v4(), "x", None).is_err());
    }

    #[test]
    fn pending_waits_are_listed_for_many_nodes_in_one_query() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        let a = repo.create(node, &NewWait::until(5_000)).unwrap();
        let done = repo.create(node, &NewWait::until(6_000)).unwrap();
        repo.set_state(done.id, WAIT_SATISFIED).unwrap();
        let listed = repo.list_pending_for_nodes(&[node, Uuid::new_v4()]).unwrap();
        assert_eq!(listed.iter().map(|w| w.id).collect::<Vec<_>>(), [a.id]);
        assert!(repo.list_pending_for_nodes(&[]).unwrap().is_empty());
    }

    #[test]
    fn create_list_due_and_state() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        let a = repo.create(node, &NewWait::until(5_000)).unwrap();
        let b = repo.create(node, &NewWait::event("github:pr 12 checks", 9_000)).unwrap();
        let c = repo.create(node, &NewWait::check("test -f done", 60, 0)).unwrap();
        assert_eq!(c.due_at, 60_000);
        assert_eq!(repo.list_pending_for_node(node).unwrap().iter().map(|w| w.id).collect::<Vec<_>>(), [a.id, b.id, c.id]);
        assert_eq!(repo.next_due(node).unwrap(), Some(5_000));
        assert_eq!(repo.due(9_000).unwrap().len(), 2);

        repo.set_state(a.id, WAIT_SATISFIED).unwrap();
        repo.reschedule(c.id, 1_000).unwrap();
        assert_eq!(repo.next_due(node).unwrap(), Some(1_000));
        assert!(repo.reschedule(a.id, 1).is_err(), "only pending waits reschedule");
        assert_eq!(repo.list_for_node(node).unwrap().len(), 3);
        assert_eq!(repo.resolve(&a.id.simple().to_string()[..8]).unwrap(), a.id);
    }

    #[test]
    fn rejects_malformed_waits() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        assert!(repo.create(node, &NewWait::event("no source", 1)).is_err());
        assert!(repo.create(node, &NewWait::check("", 60, 0)).is_err());
        assert!(repo.set_state(Uuid::new_v4(), WAIT_CANCELLED).is_err());
    }

    use crate::fleet::schema;
    use crate::outline::repos::NodeRepo;

    struct Real {
        dir: std::path::PathBuf,
        conn: Connection,
    }
    impl Drop for Real {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    fn real() -> Real {
        let dir = tod_test_util::scratch_dir(format!("tod-waits-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        Real { dir, conn }
    }
    fn node_in(r: &Real, state: &str) -> Uuid {
        let node = Uuid::new_v4();
        NodeRepo::new(&r.conn).create_with_id(node, &node.simple().to_string(), "N").unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, state).unwrap();
        node
    }
    fn pending(r: &Real, node: Uuid) -> Vec<String> {
        WaitRepo::new(&r.conn).list_pending_for_node(node).unwrap().into_iter().map(|w| w.match_spec).collect()
    }

    #[test]
    fn prune_finished_deletes_only_old_waits_that_are_not_pending() {
        let (conn, node) = conn();
        let repo = WaitRepo::new(&conn);
        let now = 100 * 24 * 60 * 60 * 1000;
        let mut ids = Vec::new();
        for state in [WAIT_SATISFIED, WAIT_CANCELLED, WAIT_EXPIRED, WAIT_PENDING] {
            let w = repo.create(node, &NewWait::until(1)).unwrap();
            if state != WAIT_PENDING {
                repo.set_state(w.id, state).unwrap();
            }
            conn.execute("UPDATE waits SET updated_at = ?2 WHERE id = ?1", params![uuid_to_blob(w.id), now - FINISHED_RETENTION_MS - 1]).unwrap();
            ids.push(w.id);
        }
        let recent = repo.create(node, &NewWait::until(1)).unwrap();
        repo.set_state(recent.id, WAIT_SATISFIED).unwrap();
        conn.execute("UPDATE waits SET updated_at = ?2 WHERE id = ?1", params![uuid_to_blob(recent.id), now - FINISHED_RETENTION_MS + 1000]).unwrap();
        assert_eq!(prune_finished(&conn, now, FINISHED_RETENTION_MS).unwrap(), 3);
        assert!(repo.get(ids[3]).unwrap().is_some(), "an old pending wait is live, not history");
        assert!(repo.get(recent.id).unwrap().is_some(), "a recent finished wait stays");
        assert!(repo.get(ids[0]).unwrap().is_none());
        assert_eq!(prune_finished(&conn, now, FINISHED_RETENTION_MS).unwrap(), 0);
    }

    #[test]
    fn the_space_spelling_is_one_spelling() {
        assert_eq!(normalize_spec("github:pr 2810 checks"), "github:pr:2810:checks");
        assert_eq!(normalize_spec("  github:pr:7:review:a,b "), "github:pr:7:review:a,b");
        let (conn, node) = conn();
        let w = WaitRepo::new(&conn).create(node, &NewWait { match_spec: "github:pr 5 checks".into(), ..NewWait::event("x:y", 1) }).unwrap();
        assert_eq!(w.match_spec, "github:pr:5:checks");
    }

    #[test]
    fn leaving_a_state_cancels_its_event_and_check_waits_but_not_an_until() {
        let r = real();
        let node = node_in(&r, "pr_draft");
        let repo = WaitRepo::new(&r.conn);
        repo.create(node, &NewWait::event("github:pr:1:ready_for_review", 5)).unwrap();
        repo.create(node, &NewWait::check("true", 60, 0)).unwrap();
        let limit = repo.create(node, &NewWait::until(9_999_999_999_999)).unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, "pr_draft").unwrap();
        assert_eq!(pending(&r, node).len(), 3, "staying put ends nothing");
        NodeRepo::new(&r.conn).set_lifecycle(node, "pr_review").unwrap();
        let left: Vec<_> = repo.list_for_node(node).unwrap();
        assert_eq!(repo.list_pending_for_node(node).unwrap().iter().map(|w| w.id).collect::<Vec<_>>(), [limit.id]);
        let cancelled = left.iter().find(|w| w.kind == KIND_EVENT).unwrap();
        assert_eq!(cancelled.state, WAIT_CANCELLED);
        assert_eq!(cancelled.detail.as_deref(), Some("lifecycle: the node left pr_draft"));
    }

    #[test]
    fn leaving_pr_review_cancels_a_parked_bot_review_wait() {
        let r = real();
        let node = node_in(&r, "pr_review");
        WaitRepo::new(&r.conn).create(node, &NewWait::event("github:pr:1:bot-review", 5)).unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, "pr_draft").unwrap();
        assert!(pending(&r, node).is_empty(), "the lifecycle move ends every event wait of the state it leaves");
        let node = node_in(&r, "pr_review");
        WaitRepo::new(&r.conn).create(node, &NewWait::event("github:pr:2:bot-review", 5)).unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, "approved").unwrap();
        assert!(pending(&r, node).is_empty());
    }

    #[test]
    fn moving_back_cancels_too() {
        let r = real();
        let node = node_in(&r, "pr_review");
        WaitRepo::new(&r.conn).create(node, &NewWait::event("github:pr:1:review", 5)).unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, "active").unwrap();
        assert!(pending(&r, node).is_empty());
    }

    #[test]
    fn the_sweep_ends_waits_by_the_rule_that_applies() {
        let r = real();
        let done = node_in(&r, "done");
        let planning = node_in(&r, "planning");
        let draft = node_in(&r, "pr_draft");
        let review = node_in(&r, "pr_review");
        let approved = node_in(&r, "approved");
        let merged = node_in(&r, "merged");
        let lost = node_in(&r, "pr_review");
        let repo = WaitRepo::new(&r.conn);
        let ev = |n, spec: &str| repo.create(n, &NewWait::event(spec, 1)).unwrap();
        ev(done, "github:pr:1:review");
        ev(planning, "github:pr 2 checks");
        ev(draft, "github:pr:3:ready_for_review");
        ev(review, "github:pr:4:ready_for_review");
        ev(review, "github:pr:4:review:alice");
        ev(review, "github:pr:4:bot-review:greptile");
        ev(review, "github:pr:4:bot-review");
        ev(approved, "github:pr:5:bot-review");
        ev(done, "github:pr:1:bot-review");
        ev(approved, "github:pr:5:merged");
        ev(approved, "github:pr:5:review");
        ev(merged, "github:release:published");
        ev(merged, "github:pr:6:merged");
        ev(lost, "github:pr:7:review");
        ev(lost, "custom:thing");
        ev(planning, "slack:message");
        r.conn.execute("INSERT INTO cloud_nodes (node_id, sandbox, user_name, accepted_at, lost_at) VALUES (?1, 's', 'u', 0, 5)", [uuid_to_blob(lost)]).unwrap();

        let swept = sweep(&r.conn, 100).unwrap();
        let mut ended: Vec<_> = swept.iter().map(|s| s.spec.as_str()).collect();
        ended.sort();
        assert_eq!(
            ended,
            [
                "custom:thing",
                "github:pr:1:bot-review",
                "github:pr:1:review",
                "github:pr:2:checks",
                "github:pr:4:ready_for_review",
                "github:pr:5:bot-review",
                "github:pr:5:review",
                "github:pr:6:merged",
                "github:pr:7:review",
            ]
        );
        assert!(swept.iter().find(|s| s.node_id == done).unwrap().reason.contains("done"));
        assert!(swept.iter().find(|s| s.node_id == lost).unwrap().reason.contains("lost"));
        assert!(swept.iter().find(|s| s.spec.ends_with("5:review")).unwrap().reason.contains("approved"));
        assert_eq!(pending(&r, draft), ["github:pr:3:ready_for_review"]);
        assert_eq!(pending(&r, review).len(), 3, "review, the named bot's review and the bare bot-review wait stay");
        assert_eq!(pending(&r, merged), ["github:release:published"]);
        assert_eq!(pending(&r, planning), ["slack:message"], "an unknown family is left alone");
    }

    #[test]
    fn an_overdue_event_wait_nobody_serves_expires_but_a_served_one_stays() {
        let r = real();
        let (idle, cloud, local, fresh) = (node_in(&r, "pr_draft"), node_in(&r, "pr_draft"), node_in(&r, "pr_draft"), node_in(&r, "pr_draft"));
        let repo = WaitRepo::new(&r.conn);
        for n in [idle, cloud, local] {
            repo.create(n, &NewWait::event("github:pr:1:ready_for_review", 1_000)).unwrap();
        }
        repo.create(fresh, &NewWait::event("github:pr:1:ready_for_review", 99_000)).unwrap();
        let until = repo.create(idle, &NewWait::until(1_000)).unwrap();
        r.conn.execute("INSERT INTO cloud_activity (node_id, started_at, heartbeat_at, what) VALUES (?1, 0, 95000, 'pr_draft')", [uuid_to_blob(cloud)]).unwrap();
        crate::activity::ActivityRepo::new(&r.conn).start(Uuid::new_v4(), local, crate::activity::KIND_RUN, "daemon", 95_000).unwrap();

        let ended = expire_overdue(&r.conn, 100_000, 10_000).unwrap();
        assert_eq!(ended.iter().map(|s| s.node_id).collect::<Vec<_>>(), [idle]);
        assert_eq!(repo.get(ended[0].wait_id).unwrap().unwrap().state, WAIT_EXPIRED);
        assert_eq!(repo.get(until.id).unwrap().unwrap().state, WAIT_PENDING, "only event waits expire");
        assert_eq!(pending(&r, cloud).len(), 1);
        assert_eq!(pending(&r, local).len(), 1);
        assert_eq!(pending(&r, fresh).len(), 1);
        assert!(expire_overdue(&r.conn, 100_000, 200_000).unwrap().is_empty(), "within the grace");
    }

    #[test]
    fn a_wait_records_the_stay_it_was_made_in_and_a_new_stay_ends_it() {
        let r = real();
        let node = node_in(&r, "pr_review");
        let repo = WaitRepo::new(&r.conn);
        let stay = current_stay(&r.conn, node).unwrap().unwrap();
        let wait = repo.create(node, &NewWait::event("github:pr:1:review", 5)).unwrap();
        assert_eq!(wait.stay, Some(stay), "the wait carries the node's stay");
        assert_eq!(repo.create(node, &NewWait::until(9)).unwrap().stay, Some(stay));
        // Setting the state it is already in is not a new stay.
        NodeRepo::new(&r.conn).set_lifecycle(node, "pr_review").unwrap();
        assert_eq!(current_stay(&r.conn, node).unwrap(), Some(stay));

        // A copy of the database that never saw the stay end (a replica):
        // the sweep ends the wait by its stay, though its spec family still fits.
        r.conn.execute("UPDATE node_lifecycle SET updated_at = updated_at + 5", []).unwrap();
        let swept = sweep(&r.conn, 100).unwrap();
        assert_eq!(swept.len(), 1, "only the event wait: an `until` outlives the stay");
        assert!(swept[0].reason.contains("stay"), "{}", swept[0].reason);
        assert_eq!(repo.get(wait.id).unwrap().unwrap().state, WAIT_CANCELLED);
        assert_eq!(repo.list_pending_for_node(node).unwrap().len(), 1);
    }

    #[test]
    fn leaving_a_state_for_a_new_stay_of_the_same_state_ends_its_waits() {
        let r = real();
        let node = node_in(&r, "pr_review");
        let repo = WaitRepo::new(&r.conn);
        repo.create(node, &NewWait::event("github:pr:1:review", 5)).unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, "pr_draft").unwrap();
        assert!(pending(&r, node).is_empty());
        // Back again later: the wait made then is of the new stay.
        r.conn.execute("UPDATE node_lifecycle SET updated_at = updated_at + 1", []).unwrap();
        NodeRepo::new(&r.conn).set_lifecycle(node, "pr_review").unwrap();
        let again = repo.create(node, &NewWait::event("github:pr:1:review", 5)).unwrap();
        assert!(sweep(&r.conn, 100).unwrap().is_empty());
        assert_eq!(again.stay, current_stay(&r.conn, node).unwrap());
    }

    #[test]
    fn an_autopilot_until_is_served_by_the_next_and_ends_with_its_stay_but_the_usage_limit_stays() {
        let r = real();
        let node = node_in(&r, "pr_review");
        let repo = WaitRepo::new(&r.conn);
        let limit = repo.create(node, &NewWait::until(9_999_999_999_999)).unwrap();
        let cli = repo.create(node, &NewWait::until(9_999_999_999_998)).unwrap();
        let first = repo.create(node, &NewWait::autopilot_until(1_000, "brought up to date")).unwrap();
        let second = repo.create(node, &NewWait::autopilot_until(2_000, "brought up to date")).unwrap();
        assert_eq!(repo.get(first.id).unwrap().unwrap().state, WAIT_SATISFIED, "the next wait serves the last");
        assert_eq!(repo.get(second.id).unwrap().unwrap().state, WAIT_PENDING);
        assert_eq!(repo.list_pending_for_node(node).unwrap().len(), 3);
        NodeRepo::new(&r.conn).set_lifecycle(node, "approved").unwrap();
        let ids: Vec<_> = repo.list_pending_for_node(node).unwrap().iter().map(|w| w.id).collect();
        assert_eq!(ids, [cli.id, limit.id], "only the autopilot's own wait ended with the stay");
        assert_eq!(repo.get(second.id).unwrap().unwrap().state, WAIT_CANCELLED);
    }

    #[test]
    fn the_sweep_heals_leaked_autopilot_untils_and_leaves_the_usage_limit() {
        let r = real();
        let node = node_in(&r, "pr_review");
        let repo = WaitRepo::new(&r.conn);
        // Rows as the old code left them: no marker, a detail, one per pass.
        let legacy = |due: i64| {
            let id = Uuid::new_v4();
            r.conn
                .execute(
                    "INSERT INTO waits (id, node_id, kind, match_spec, due_at, state, created_at, updated_at, detail, stay)
                     VALUES (?1, ?2, 'until', '', ?3, 'pending', ?3, ?3, 'the pull request to be brought up to date', ?4)",
                    params![uuid_to_blob(id), uuid_to_blob(node), due, current_stay(&r.conn, node).unwrap()],
                )
                .unwrap();
            id
        };
        let old = [legacy(1_000), legacy(2_000), legacy(3_000)];
        let limit = repo.create(node, &NewWait::until(9_999_999_999_999)).unwrap();
        let swept = sweep(&r.conn, 10_000).unwrap();
        assert_eq!(swept.len(), 2, "the two the newest supersedes; the newest is in its live stay");
        assert!(swept.iter().all(|s| s.reason.contains("later wait")));
        assert_eq!(repo.get(old[2]).unwrap().unwrap().state, WAIT_PENDING);
        // The node moves on without this copy hearing of it: the stay has ended.
        r.conn.execute("UPDATE node_lifecycle SET updated_at = updated_at + 5, state = 'approved'", []).unwrap();
        let swept = sweep(&r.conn, 10_000).unwrap();
        assert_eq!(swept.len(), 1);
        assert!(swept[0].reason.contains("stay"), "{}", swept[0].reason);
        assert_eq!(repo.list_pending_for_node(node).unwrap().iter().map(|w| w.id).collect::<Vec<_>>(), [limit.id]);
    }

    #[test]
    fn every_wait_kind_names_its_give_up_behaviour() {
        for kind in KINDS {
            assert!(GiveUp::for_kind(kind).is_some(), "{kind} names no give-up behaviour");
        }
        assert_eq!(GiveUp::for_kind(KIND_UNTIL), Some(GiveUp::WakeAtTime));
        assert!(GiveUp::for_kind("nonsense").is_none());
        assert!(!GiveUp::WakeAtTime.expires_when_unserved());
        assert!(GiveUp::LookAtDeadline.expires_when_unserved() && GiveUp::RunAtInterval.expires_when_unserved());
    }

    #[test]
    fn an_overdue_check_wait_expires_but_an_overdue_until_does_not() {
        let r = real();
        let node = node_in(&r, "active");
        let repo = WaitRepo::new(&r.conn);
        let check = repo.create(node, &NewWait::check("true", 60, 0)).unwrap();
        let until = repo.create(node, &NewWait::until(1_000)).unwrap();
        let ended = expire_overdue(&r.conn, 10_000_000, 10_000).unwrap();
        assert_eq!(ended.iter().map(|s| s.wait_id).collect::<Vec<_>>(), [check.id]);
        assert_eq!(repo.get(until.id).unwrap().unwrap().state, WAIT_PENDING);
    }

    #[test]
    fn expired_by_is_the_one_past_due_check() {
        let mut w = Wait {
            id: Uuid::nil(),
            node_id: Uuid::nil(),
            kind: KIND_EVENT.into(),
            match_spec: "github:pr:1:review".into(),
            every_secs: None,
            due_at: 1_000_000,
            state: WAIT_PENDING.into(),
            created_at: 0,
            updated_at: 1_000_000 - 60_000,
            detail: None,
            attempt: 0,
            max_attempts: None,
            last_error: None,
            stay: None,
        };
        // Not served by a scheduler: ten minutes of grace.
        assert_eq!(w.expired_by(1_000_000 + UNSERVED_GRACE_MS, false), None);
        assert_eq!(w.expired_by(1_000_000 + UNSERVED_GRACE_MS + 1, false), Some(UNSERVED_GRACE_MS + 1));
        // Served: two of its own intervals, at least two minutes.
        assert_eq!(w.expired_by(1_000_000 + OVERDUE_MIN_GRACE_MS, true), None);
        assert!(w.expired_by(1_000_000 + OVERDUE_MIN_GRACE_MS + 1, true).is_some());
        // A long interval is capped, so a four-hour cadence is not eight hours of silence.
        w.updated_at = w.due_at - 4 * 60 * 60 * 1000;
        assert!(w.expired_by(1_000_000 + OVERDUE_MAX_GRACE_MS + 1, true).is_some());
        assert_eq!(w.expired_by(1_000_000 + OVERDUE_MAX_GRACE_MS, true), None);
        // Not yet due is never expired.
        assert_eq!(w.expired_by(999_999, true), None);
    }

    #[test]
    fn parses_times() {
        assert_eq!(parse_duration("90").unwrap(), 90);
        assert_eq!(parse_duration("2h").unwrap(), 7200);
        assert!(parse_duration("2w").is_err());
        assert_eq!(parse_time("+5m", 1000).unwrap(), 301_000);
        assert_eq!(parse_time("1970-01-01T00:00:10Z", 0).unwrap(), 10_000);
    }
}
