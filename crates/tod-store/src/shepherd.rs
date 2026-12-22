//! The Shepherd's state (`doc/redesign/supervision.md`, REQ-SHEPHERD-01):
//! whether it is on, which tasks it holds, the step each is on, and every
//! step so far. `tod-agentd` runs it (`tod_core::shepherd`); the app and
//! `tod-cli shepherd` read it and turn it on, pause, resume, and steer it.
//!
//! Machine-local, not synced: the daemon on this machine is what shepherds
//! this machine's runs. Not journaled: what the Shepherd does to a task (a
//! start, a resume, a request, a lesson) is recorded where it happens, on the
//! task's Activity and in its own tables, which are.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

/// The actor the daemon's Shepherd writes as (`tod_core::shepherd`).
pub const DAEMON_ACTOR: &str = "shepherd:daemon";

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS shepherd_state (
        id          INTEGER PRIMARY KEY CHECK (id = 1),
        enabled     INTEGER NOT NULL DEFAULT 0,
        paused      INTEGER NOT NULL DEFAULT 0,
        started_at  INTEGER,
        updated_at  INTEGER NOT NULL,
        slots       INTEGER NOT NULL DEFAULT 3,
        day_limit_usd INTEGER NOT NULL DEFAULT 40,
        run_since   INTEGER,
        moved       INTEGER NOT NULL DEFAULT 0,
        source      TEXT
    );
    CREATE TABLE IF NOT EXISTS shepherd_tasks (
        node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        grp         TEXT NOT NULL,
        why         TEXT NOT NULL DEFAULT '',
        step        TEXT NOT NULL DEFAULT '',
        attempts    INTEGER NOT NULL DEFAULT 0,
        first       INTEGER NOT NULL DEFAULT 0,
        entered_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL,
        diagnose    INTEGER NOT NULL DEFAULT 0,
        diagnosis   TEXT,
        stall       TEXT NOT NULL DEFAULT '',
        diagnoses   INTEGER NOT NULL DEFAULT 0,
        found       TEXT NOT NULL DEFAULT '',
        problem     TEXT,
        seen_build  TEXT NOT NULL DEFAULT '',
        trial_at    INTEGER,
        phase       TEXT NOT NULL DEFAULT ''
    );
    CREATE TABLE IF NOT EXISTS shepherd_steps (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        at          INTEGER NOT NULL,
        text        TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_shepherd_steps_node ON shepherd_steps(node_id, at);
";

/// Make the tables, and add the columns a table made by an older build lacks.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLES)?;
    let mut columns = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(shepherd_state)")?;
        for name in stmt.query_map([], |row| row.get::<_, String>(1))? {
            columns.push(name?);
        }
    }
    for (column, ddl) in [
        ("slots", "slots INTEGER NOT NULL DEFAULT 3"),
        ("day_limit_usd", "day_limit_usd INTEGER NOT NULL DEFAULT 40"),
        ("run_since", "run_since INTEGER"),
        ("moved", "moved INTEGER NOT NULL DEFAULT 0"),
        ("source", "source TEXT"),
    ] {
        if !columns.iter().any(|c| c == column) {
            conn.execute_batch(&format!("ALTER TABLE shepherd_state ADD COLUMN {ddl}"))?;
        }
    }
    let mut columns = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(shepherd_tasks)")?;
        for name in stmt.query_map([], |row| row.get::<_, String>(1))? {
            columns.push(name?);
        }
    }
    for (column, ddl) in [
        ("diagnose", "diagnose INTEGER NOT NULL DEFAULT 0"),
        ("diagnosis", "diagnosis TEXT"),
        ("stall", "stall TEXT NOT NULL DEFAULT ''"),
        ("diagnoses", "diagnoses INTEGER NOT NULL DEFAULT 0"),
        ("found", "found TEXT NOT NULL DEFAULT ''"),
        ("problem", "problem TEXT"),
        ("seen_build", "seen_build TEXT NOT NULL DEFAULT ''"),
        ("trial_at", "trial_at INTEGER"),
        ("phase", "phase TEXT NOT NULL DEFAULT ''"),
    ] {
        if !columns.iter().any(|c| c == column) {
            conn.execute_batch(&format!("ALTER TABLE shepherd_tasks ADD COLUMN {ddl}"))?;
        }
    }
    Ok(())
}

/// Most tasks it moves at once, and the default.
pub const SLOTS: std::ops::RangeInclusive<i64> = 1..=12;
/// What a task may spend in a day before it comes to the user, in dollars.
pub const DAY_LIMIT_USD: std::ops::RangeInclusive<i64> = 1..=1000;

/// The groups of the Shepherd panel, in its order.
pub const UP_NEXT: &str = "up_next";
pub const SHEPHERDING: &str = "shepherding";
pub const MOVING: &str = "moving";
pub const WAITING_FIX: &str = "waiting_fix";
pub const HANDED: &str = "handed";
pub const LEFT: &str = "left";
pub const FINISHED: &str = "finished";
pub const GROUPS: [&str; 7] = [SHEPHERDING, UP_NEXT, MOVING, WAITING_FIX, HANDED, LEFT, FINISHED];

/// Whether the Shepherd is on, and paused, its limits and this run's count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct State {
    /// Off until the user turns it on; then on for good, paused or not.
    pub enabled: bool,
    pub paused: bool,
    /// When it was last turned on or resumed (ms).
    pub started_at: Option<i64>,
    /// Most tasks it moves at once.
    pub slots: i64,
    /// A task that spent more than this in the last day comes to the user.
    pub day_limit_usd: i64,
    /// When it was turned on: the run its totals count from.
    pub run_since: Option<i64>,
    /// Tasks it got moving in this run.
    pub moved: i64,
}

impl Default for State {
    fn default() -> Self {
        State { enabled: false, paused: false, started_at: None, slots: 3, day_limit_usd: 40, run_since: None, moved: 0 }
    }
}

impl State {
    /// It takes and moves tasks now.
    pub fn running(&self) -> bool {
        self.enabled && !self.paused
    }
}

/// A task the Shepherd holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Task {
    pub node_id: Uuid,
    /// One of [`GROUPS`].
    pub group: String,
    /// Why it stalled, in words.
    pub why: String,
    /// What is happening now, or what happened last.
    pub step: String,
    /// How many times the Shepherd got it moving in this hold.
    pub attempts: i64,
    /// The user asked for it next.
    pub first: bool,
    pub entered_at: i64,
    pub updated_at: i64,
    /// A diagnosis is owed: the task's next run starts with the diagnosis
    /// session (`tod_core::autopilot`), before it is handed to the user.
    pub diagnose: bool,
    /// What the diagnosis found, once it has run.
    pub diagnosis: Option<String>,
    /// Why it stalled when its diagnosis was owed: the diagnosis run's own end
    /// replaces the run's reason, this keeps the real one.
    pub stall: String,
    /// How many diagnoses this hold has had.
    pub diagnoses: i64,
    /// What the diagnosis blames: [`FOUND_TOD`], [`FOUND_TASK`] or
    /// [`FOUND_NOTHING`]; empty before one.
    pub found: String,
    /// The problem in tod it waits for, by the stall's signature.
    pub problem: Option<String>,
    /// The build of tod that problem was last seen on.
    pub seen_build: String,
    /// When it became the task a new build is tried on.
    pub trial_at: Option<i64>,
    /// The lifecycle state it stalled in.
    pub phase: String,
}

/// A diagnosis blames tod itself.
pub const FOUND_TOD: &str = "tod";
/// A diagnosis blames the task, its settings, or something only a person has.
pub const FOUND_TASK: &str = "task";
/// A diagnosis found no cause.
pub const FOUND_NOTHING: &str = "nothing";

/// One step the Shepherd took on a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub at: i64,
    pub text: String,
}

/// A write of the Shepherd's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Turn it on (running) or off.
    Enable { on: bool, at: i64 },
    /// Pause or resume it; refused while it is off.
    Pause { paused: bool, at: i64 },
    /// Put a task in a group with what is happening, noted as a step.
    Put { node: Uuid, group: String, why: Option<String>, step: String, attempts: Option<i64>, at: i64 },
    /// The user: do this task next.
    DoNext { node: Uuid, at: i64 },
    /// The user: no longer next (undoes `DoNext`).
    NotNext { node: Uuid, at: i64 },
    /// The user: most tasks at once, and the day's spending limit per task.
    Limits { slots: i64, day_limit_usd: i64, at: i64 },
    /// The user: leave this task to me.
    Leave { node: Uuid, at: i64 },
    /// The user: give it back to the Shepherd.
    GiveBack { node: Uuid, at: i64 },
    /// Forget a task (it finished long ago, or left the store).
    Forget { node: Uuid },
    /// The daemon: before handing the task over, its next run diagnoses why
    /// it stalled (`stall`, in lifecycle state `phase`).
    Diagnose { node: Uuid, stall: String, phase: String, at: i64 },
    /// The daemon: `problem` in tod stops this task on `build`; it waits for
    /// another build.
    Hold { node: Uuid, problem: String, build: String, step: String, at: i64 },
    /// The daemon: try this waiting task on `build`, which its problem has not
    /// been seen on.
    Try { node: Uuid, build: String, at: i64 },
    /// The daemon: `problem` is gone in `build`: every task waiting for it goes
    /// back Up next, and the one it was tried on goes on.
    Solved { problem: String, build: String, at: i64 },
    /// The user: take tasks only from this saved collection
    /// (`crate::saved_views`), or from every stalled task (`None`).
    Source { collection: Option<String>, at: i64 },
    /// The diagnosis session (or its run, when the session recorded none):
    /// what it found. `tod` says the cause is in the app, not the task;
    /// `unknown` that it found none, and `cause` says what was looked at.
    Diagnosed {
        node: Uuid,
        cause: String,
        suggest: String,
        tod: bool,
        #[serde(default)]
        unknown: bool,
        at: i64,
    },
}

/// The words a diagnosis is kept and shown in.
pub fn diagnosis_text(cause: &str, suggest: &str, tod: bool) -> String {
    let mut out = cause.trim().to_string();
    if !suggest.trim().is_empty() {
        out.push_str(&format!(" Suggested: {}", suggest.trim()));
    }
    if tod {
        out.push_str(" (The cause is in the app, not the task.)");
    }
    out
}

/// A build as it is shown: its commit, without the source stamp after it.
pub fn build_name(build: &str) -> &str {
    build.split_whitespace().next().unwrap_or(build)
}

/// Apply `op` as `actor`: a diagnosis is recorded only by the diagnosis
/// session focused on that task, or by its run.
pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    if let Op::Diagnosed { node, .. } = op {
        let conversation = crate::conversation::actor_conversation(actor)
            .or_else(|| crate::conversation::agent_actor_conversation(actor));
        if let Some(id) = conversation {
            let found = crate::conversation::ConversationRepo::new(conn).get(id)?;
            let ok = found.is_some_and(|c| {
                c.protocol == crate::conversation::ProtocolKind::Diagnose
                    && c.focus == crate::conversation::Focus::Node(*node)
            });
            if !ok {
                bail!("only the Shepherd's diagnosis session about task {node} records its diagnosis");
            }
        } else if actor != "autopilot" {
            bail!("only the Shepherd's diagnosis session records a diagnosis");
        }
    }
    apply(conn, op)
}

/// Whether the Shepherd's tables exist. They are made by the store's
/// ensure step on a write connection; a read of a database nothing has
/// opened for writing since this build reads as off, holding nothing.
fn has_tables(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'shepherd_state'",
        [],
        |row| row.get::<_, i64>(0),
    )? > 0)
}

pub fn state(conn: &Connection) -> Result<State> {
    if !has_tables(conn)? {
        return Ok(State::default());
    }
    Ok(conn
        .query_row(
            "SELECT enabled, paused, started_at, slots, day_limit_usd, run_since, moved FROM shepherd_state WHERE id = 1",
            [],
            |row| {
                Ok(State {
                    enabled: row.get(0)?,
                    paused: row.get(1)?,
                    started_at: row.get(2)?,
                    slots: row.get(3)?,
                    day_limit_usd: row.get(4)?,
                    run_since: row.get(5)?,
                    moved: row.get(6)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

/// The saved collection it takes tasks from; none is every stalled task.
pub fn source(conn: &Connection) -> Result<Option<String>> {
    if !has_tables(conn)? {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT source FROM shepherd_state WHERE id = 1", [], |row| row.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

fn task_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        node_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
        group: row.get(1)?,
        why: row.get(2)?,
        step: row.get(3)?,
        attempts: row.get(4)?,
        first: row.get(5)?,
        entered_at: row.get(6)?,
        updated_at: row.get(7)?,
        diagnose: row.get(8)?,
        diagnosis: row.get(9)?,
        stall: row.get(10)?,
        diagnoses: row.get(11)?,
        found: row.get(12)?,
        problem: row.get(13)?,
        seen_build: row.get(14)?,
        trial_at: row.get(15)?,
        phase: row.get(16)?,
    })
}

const TASK_COLUMNS: &str = "node_id, grp, why, step, attempts, first, entered_at, updated_at, diagnose, diagnosis, \
     stall, diagnoses, found, problem, seen_build, trial_at, phase";

/// Every task it holds, in the panel's order: by group, then the user's
/// "next" first, then the longest waiting.
pub fn tasks(conn: &Connection) -> Result<Vec<Task>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!("SELECT {TASK_COLUMNS} FROM shepherd_tasks"))?;
    let mut out: Vec<Task> = stmt.query_map([], task_of)?.collect::<rusqlite::Result<_>>()?;
    let rank = |g: &str| GROUPS.iter().position(|x| *x == g).unwrap_or(GROUPS.len());
    out.sort_by_key(|t| (rank(&t.group), !t.first, t.entered_at));
    Ok(out)
}

pub fn task(conn: &Connection, node: Uuid) -> Result<Option<Task>> {
    if !has_tables(conn)? {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            &format!("SELECT {TASK_COLUMNS} FROM shepherd_tasks WHERE node_id = ?1"),
            params![uuid_to_blob(node)],
            task_of,
        )
        .optional()?)
}

/// The task's steps, oldest first.
pub fn steps(conn: &Connection, node: Uuid) -> Result<Vec<Step>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT at, text FROM shepherd_steps WHERE node_id = ?1 ORDER BY at, id")?;
    Ok(stmt
        .query_map(params![uuid_to_blob(node)], |row| Ok(Step { at: row.get(0)?, text: row.get(1)? }))?
        .collect::<rusqlite::Result<_>>()?)
}

fn step(conn: &Connection, node: Uuid, at: i64, text: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO shepherd_steps (node_id, at, text) VALUES (?1, ?2, ?3)",
        params![uuid_to_blob(node), at, text],
    )?;
    Ok(())
}

fn set_group(conn: &Connection, node: Uuid, group: &str, text: &str, at: i64) -> Result<()> {
    if task(conn, node)?.is_none() {
        bail!("the Shepherd does not hold task {node}");
    }
    conn.execute(
        "UPDATE shepherd_tasks SET grp = ?2, step = ?3, first = 0, problem = NULL, trial_at = NULL, updated_at = ?4
         WHERE node_id = ?1",
        params![uuid_to_blob(node), group, text, at],
    )?;
    step(conn, node, at, text)
}

/// Apply `op`. Returns what it did, as JSON for `tod-cli`.
pub fn apply(conn: &Connection, op: &Op) -> Result<serde_json::Value> {
    match op {
        Op::Enable { on, at } => {
            // Turning it on starts a run: its totals count from now.
            conn.execute(
                "INSERT INTO shepherd_state (id, enabled, paused, started_at, updated_at, run_since, moved)
                 VALUES (1, ?1, 0, ?2, ?3, ?2, 0)
                 ON CONFLICT(id) DO UPDATE SET enabled = ?1, paused = 0, started_at = ?2, updated_at = ?3,
                 run_since = CASE WHEN ?1 AND NOT enabled THEN ?2 ELSE run_since END,
                 moved = CASE WHEN ?1 AND NOT enabled THEN 0 ELSE moved END",
                params![on, on.then_some(*at), at],
            )?;
        }
        Op::Source { collection, at } => {
            if let Some(id) = collection
                && crate::saved_views::collection(conn, id)?.is_none()
            {
                bail!("no saved collection {id}");
            }
            conn.execute(
                "INSERT INTO shepherd_state (id, enabled, paused, updated_at, source) VALUES (1, 0, 0, ?2, ?1)
                 ON CONFLICT(id) DO UPDATE SET source = ?1, updated_at = ?2",
                params![collection, at],
            )?;
        }
        Op::Pause { paused, at } => {
            if !state(conn)?.enabled {
                bail!("the Shepherd is off: turn it on first (`tod-cli shepherd enable`, or Settings › Shepherding)");
            }
            conn.execute(
                "UPDATE shepherd_state SET paused = ?1, started_at = CASE WHEN ?1 THEN started_at ELSE ?2 END,
                 updated_at = ?2 WHERE id = 1",
                params![paused, at],
            )?;
        }
        Op::Put { node, group, why, step: text, attempts, at } => {
            if !GROUPS.contains(&group.as_str()) {
                bail!("unknown Shepherd group {group}");
            }
            let held = task(conn, *node)?;
            // Counted once each time it gets moving.
            if group == MOVING && attempts.is_some_and(|n| n > held.as_ref().map_or(0, |t| t.attempts)) {
                conn.execute("UPDATE shepherd_state SET moved = moved + 1 WHERE id = 1", [])?;
            }
            // A task the user left stays theirs until they give it back.
            if held.as_ref().is_some_and(|t| t.group == LEFT) && group != LEFT {
                bail!("task {node} is left to the user");
            }
            conn.execute(
                "INSERT INTO shepherd_tasks (node_id, grp, why, step, attempts, first, entered_at, updated_at)
                 VALUES (?1, ?2, COALESCE(?3, ''), ?4, COALESCE(?5, 0), 0, ?6, ?6)
                 ON CONFLICT(node_id) DO UPDATE SET grp = ?2, why = COALESCE(?3, why), step = ?4,
                 attempts = COALESCE(?5, attempts), updated_at = ?6,
                 diagnose = CASE WHEN ?5 = 0 THEN 0 ELSE diagnose END,
                 diagnosis = CASE WHEN ?5 = 0 THEN NULL ELSE diagnosis END,
                 stall = CASE WHEN ?5 = 0 THEN '' ELSE stall END,
                 diagnoses = CASE WHEN ?5 = 0 THEN 0 ELSE diagnoses END,
                 found = CASE WHEN ?5 = 0 THEN '' ELSE found END,
                 problem = CASE WHEN ?5 = 0 OR ?2 IN ('handed', 'finished') THEN NULL ELSE problem END,
                 trial_at = CASE WHEN ?5 = 0 OR ?2 IN ('handed', 'finished') THEN NULL ELSE trial_at END,
                 entered_at = CASE WHEN grp IN ('finished', 'handed') AND ?2 = 'up_next' THEN ?6 ELSE entered_at END",
                params![uuid_to_blob(*node), group, why, text, attempts, at],
            )?;
            step(conn, *node, *at, text)?;
        }
        Op::DoNext { node, at } => {
            let Some(held) = task(conn, *node)? else { bail!("the Shepherd does not hold task {node}") };
            if held.group != UP_NEXT {
                bail!("only a task Up next can be done next (this one is {})", held.group);
            }
            conn.execute(
                "UPDATE shepherd_tasks SET first = 1, updated_at = ?2 WHERE node_id = ?1",
                params![uuid_to_blob(*node), at],
            )?;
            step(conn, *node, *at, "You asked for it next")?;
        }
        Op::NotNext { node, at } => {
            if task(conn, *node)?.is_none() {
                bail!("the Shepherd does not hold task {node}");
            }
            conn.execute(
                "UPDATE shepherd_tasks SET first = 0, updated_at = ?2 WHERE node_id = ?1",
                params![uuid_to_blob(*node), at],
            )?;
            step(conn, *node, *at, "No longer next")?;
        }
        Op::Limits { slots, day_limit_usd, at } => {
            if !SLOTS.contains(slots) {
                bail!("tasks at once must be {} to {}, not {slots}", SLOTS.start(), SLOTS.end());
            }
            if !DAY_LIMIT_USD.contains(day_limit_usd) {
                bail!(
                    "the day's limit must be {} to {} dollars, not {day_limit_usd}",
                    DAY_LIMIT_USD.start(),
                    DAY_LIMIT_USD.end()
                );
            }
            conn.execute(
                "INSERT INTO shepherd_state (id, updated_at, slots, day_limit_usd) VALUES (1, ?3, ?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET slots = ?1, day_limit_usd = ?2, updated_at = ?3",
                params![slots, day_limit_usd, at],
            )?;
        }
        Op::Leave { node, at } => {
            if task(conn, *node)?.is_none() {
                conn.execute(
                    "INSERT INTO shepherd_tasks (node_id, grp, entered_at, updated_at) VALUES (?1, 'left', ?2, ?2)",
                    params![uuid_to_blob(*node), at],
                )?;
                step(conn, *node, *at, "Left to you")?;
            } else {
                set_group(conn, *node, LEFT, "Left to you", *at)?;
            }
        }
        Op::GiveBack { node, at } => {
            let Some(held) = task(conn, *node)? else { bail!("the Shepherd does not hold task {node}") };
            if held.group != LEFT {
                bail!("task {node} is not left to you");
            }
            conn.execute(
                "UPDATE shepherd_tasks SET grp = 'up_next', step = 'Given back', attempts = 0, diagnose = 0,
                 diagnosis = NULL, stall = '', diagnoses = 0, found = '', problem = NULL, trial_at = NULL, entered_at = ?2,
                 updated_at = ?2 WHERE node_id = ?1",
                params![uuid_to_blob(*node), at],
            )?;
            step(conn, *node, *at, "Given back")?;
        }
        Op::Forget { node } => {
            conn.execute("DELETE FROM shepherd_steps WHERE node_id = ?1", params![uuid_to_blob(*node)])?;
            conn.execute("DELETE FROM shepherd_tasks WHERE node_id = ?1", params![uuid_to_blob(*node)])?;
        }
        Op::Diagnose { node, stall, phase, at } => {
            if task(conn, *node)?.is_none() {
                bail!("the Shepherd does not hold task {node}");
            }
            conn.execute(
                "UPDATE shepherd_tasks SET diagnose = 1, diagnosis = NULL, step = 'Diagnosing why it stalled',
                 grp = 'moving', why = ?3, stall = ?3, phase = ?4, diagnoses = diagnoses + 1, found = '',
                 problem = NULL, trial_at = NULL, updated_at = ?2 WHERE node_id = ?1",
                params![uuid_to_blob(*node), at, stall, phase],
            )?;
            step(conn, *node, *at, "Diagnosing why it stalled")?;
        }
        Op::Hold { node, problem, build, step: text, at } => {
            let Some(held) = task(conn, *node)? else { bail!("the Shepherd does not hold task {node}") };
            if held.group == LEFT {
                bail!("task {node} is left to the user");
            }
            conn.execute(
                "UPDATE shepherd_tasks SET grp = 'waiting_fix', step = ?2, problem = ?3, seen_build = ?4,
                 trial_at = NULL, first = 0, updated_at = ?5 WHERE node_id = ?1",
                params![uuid_to_blob(*node), text, problem, build, at],
            )?;
            step(conn, *node, *at, text)?;
        }
        Op::Try { node, build, at } => {
            let held = task(conn, *node)?;
            if held.is_none_or(|t| t.group != WAITING_FIX) {
                bail!("task {node} is not waiting for a fix to tod");
            }
            let text = format!("Trying it on tod {}", build_name(build));
            conn.execute(
                "UPDATE shepherd_tasks SET grp = 'up_next', step = ?2, seen_build = ?3, trial_at = ?4, attempts = 0,
                 first = 1, updated_at = ?4 WHERE node_id = ?1",
                params![uuid_to_blob(*node), text, build, at],
            )?;
            step(conn, *node, *at, &text)?;
        }
        Op::Solved { problem, build, at } => {
            let text = format!("Fixed in tod {}", build_name(build));
            for held in tasks(conn)?.into_iter().filter(|t| t.problem.as_deref() == Some(problem)) {
                conn.execute(
                    "UPDATE shepherd_tasks SET problem = NULL, trial_at = NULL, diagnosis = NULL, stall = '', diagnoses = 0,
                     found = '', updated_at = ?2 WHERE node_id = ?1",
                    params![uuid_to_blob(held.node_id), at],
                )?;
                if held.group == WAITING_FIX {
                    conn.execute(
                        "UPDATE shepherd_tasks SET grp = 'up_next', step = ?2, attempts = 0, entered_at = ?3 WHERE node_id = ?1",
                        params![uuid_to_blob(held.node_id), format!("{text}: up next"), at],
                    )?;
                }
                step(conn, held.node_id, *at, &text)?;
            }
        }
        Op::Diagnosed { node, cause, suggest, tod, unknown, at } => {
            let Some(held) = task(conn, *node)? else { bail!("the Shepherd does not hold task {node}") };
            if !held.diagnose {
                bail!("no diagnosis of task {node} is owed");
            }
            if cause.trim().is_empty() {
                bail!("say what caused the stall (--cause)");
            }
            if *tod && *unknown {
                bail!("a diagnosis that found no cause cannot say the cause is in the app: give --app or --unknown, not both");
            }
            let text = diagnosis_text(cause, suggest, *tod);
            let found = match (tod, unknown) {
                (true, _) => FOUND_TOD,
                (_, true) => FOUND_NOTHING,
                _ => FOUND_TASK,
            };
            conn.execute(
                "UPDATE shepherd_tasks SET diagnose = 0, diagnosis = ?2, found = ?4, updated_at = ?3 WHERE node_id = ?1",
                params![uuid_to_blob(*node), text, at, found],
            )?;
            step(conn, *node, *at, &format!("Diagnosed: {text}"))?;
        }
    }
    Ok(serde_json::json!({ "state": state(conn)?, "tasks": tasks(conn)?.len() }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_database_without_the_tables_reads_as_off() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let state = super::state(&conn).unwrap();
        assert!(!state.enabled && !state.paused);
        assert!(super::tasks(&conn).unwrap().is_empty());
    }

    use super::*;

    fn conn() -> (Connection, Uuid, Uuid) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE nodes (id BLOB PRIMARY KEY);").unwrap();
        conn.execute_batch(CREATE_TABLES).unwrap();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        for id in [a, b] {
            conn.execute("INSERT INTO nodes (id) VALUES (?1)", params![uuid_to_blob(id)]).unwrap();
        }
        (conn, a, b)
    }

    fn put(conn: &Connection, node: Uuid, group: &str, at: i64) -> Result<serde_json::Value> {
        apply(conn, &Op::Put { node, group: group.into(), why: None, step: group.into(), attempts: None, at })
    }

    #[test]
    fn limits_are_checked_moves_are_counted_and_a_run_starts_when_turned_on() {
        let (conn, a, _) = conn();
        assert!(apply(&conn, &Op::Limits { slots: 0, day_limit_usd: 40, at: 1 }).is_err());
        assert!(apply(&conn, &Op::Limits { slots: 3, day_limit_usd: 5000, at: 1 }).is_err());
        apply(&conn, &Op::Limits { slots: 5, day_limit_usd: 20, at: 1 }).unwrap();
        apply(&conn, &Op::Enable { on: true, at: 2 }).unwrap();
        let state = state(&conn).unwrap();
        assert_eq!((state.slots, state.day_limit_usd, state.run_since, state.moved), (5, 20, Some(2), 0));
        let moving = |attempts, at| Op::Put { node: a, group: MOVING.into(), why: None, step: "x".into(), attempts: Some(attempts), at };
        apply(&conn, &moving(1, 3)).unwrap();
        apply(&conn, &moving(1, 4)).unwrap();
        assert_eq!(super::state(&conn).unwrap().moved, 1, "counted once per time it got moving");
        apply(&conn, &Op::Pause { paused: true, at: 5 }).unwrap();
        apply(&conn, &Op::Pause { paused: false, at: 6 }).unwrap();
        assert_eq!(super::state(&conn).unwrap().run_since, Some(2), "a resume goes on with the run");
        apply(&conn, &Op::Enable { on: true, at: 7 }).unwrap();
        assert_eq!(super::state(&conn).unwrap().run_since, Some(2), "turning on what is on is no new run");
    }

    /// A kept reason hid the next failure: the task went to the user with the old one.
    #[test]
    fn a_task_tried_afresh_forgets_why_it_stalled_before() {
        let (conn, a, _) = conn();
        let stalled = |at| {
            apply(&conn, &Op::Diagnose { node: a, stall: "Not started".into(), phase: "proposed".into(), at }).unwrap();
            assert_eq!(task(&conn, a).unwrap().unwrap().stall, "Not started");
        };
        put(&conn, a, UP_NEXT, 1).unwrap();
        stalled(2);
        let afresh = Op::Put { node: a, group: UP_NEXT.into(), why: None, step: "x".into(), attempts: Some(0), at: 3 };
        apply(&conn, &afresh).unwrap();
        assert_eq!(task(&conn, a).unwrap().unwrap().stall, "");
        stalled(4);
        apply(&conn, &Op::Leave { node: a, at: 5 }).unwrap();
        apply(&conn, &Op::GiveBack { node: a, at: 6 }).unwrap();
        assert_eq!(task(&conn, a).unwrap().unwrap().stall, "");
    }

    #[test]
    fn an_older_table_gets_the_new_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE shepherd_state (id INTEGER PRIMARY KEY CHECK (id = 1), enabled INTEGER NOT NULL DEFAULT 0,
             paused INTEGER NOT NULL DEFAULT 0, started_at INTEGER, updated_at INTEGER NOT NULL);
             INSERT INTO shepherd_state (id, enabled, updated_at) VALUES (1, 1, 1);
             CREATE TABLE nodes (id BLOB PRIMARY KEY);",
        )
        .unwrap();
        ensure(&conn).unwrap();
        ensure(&conn).unwrap();
        let state = state(&conn).unwrap();
        assert!(state.enabled);
        assert_eq!((state.slots, state.day_limit_usd), (3, 40));
    }

    #[test]
    fn it_is_off_until_turned_on_and_pauses_only_when_on() {
        let (conn, ..) = conn();
        assert!(!state(&conn).unwrap().enabled);
        assert!(apply(&conn, &Op::Pause { paused: true, at: 1 }).is_err());
        apply(&conn, &Op::Enable { on: true, at: 2 }).unwrap();
        assert!(state(&conn).unwrap().running());
        apply(&conn, &Op::Pause { paused: true, at: 3 }).unwrap();
        let s = state(&conn).unwrap();
        assert!(s.enabled && s.paused && !s.running());
        apply(&conn, &Op::Pause { paused: false, at: 4 }).unwrap();
        assert_eq!(state(&conn).unwrap().started_at, Some(4));
    }

    #[test]
    fn tasks_are_in_the_panels_order_and_next_comes_first() {
        let (conn, a, b) = conn();
        put(&conn, a, UP_NEXT, 1).unwrap();
        put(&conn, b, UP_NEXT, 2).unwrap();
        assert_eq!(tasks(&conn).unwrap()[0].node_id, a);
        apply(&conn, &Op::DoNext { node: b, at: 3 }).unwrap();
        assert_eq!(tasks(&conn).unwrap()[0].node_id, b);
        put(&conn, a, SHEPHERDING, 4).unwrap();
        assert_eq!(tasks(&conn).unwrap()[0].node_id, a, "being shepherded comes first");
        assert_eq!(steps(&conn, a).unwrap().len(), 2);
    }

    #[test]
    fn a_task_left_to_the_user_stays_theirs_until_given_back() {
        let (conn, a, _) = conn();
        put(&conn, a, UP_NEXT, 1).unwrap();
        apply(&conn, &Op::Leave { node: a, at: 2 }).unwrap();
        assert!(put(&conn, a, SHEPHERDING, 3).is_err());
        apply(&conn, &Op::GiveBack { node: a, at: 4 }).unwrap();
        // A diagnosis is owed by the daemon and recorded by its session, or the run.
        assert!(run_op(&conn, "user", &Op::Diagnosed { node: a, cause: "x".into(), suggest: String::new(), tod: false, unknown: false, at: 5 }).is_err());
        assert!(apply(&conn, &Op::Diagnosed { node: a, cause: "x".into(), suggest: String::new(), tod: false, unknown: false, at: 5 }).is_err(), "none owed");
        apply(&conn, &Op::Diagnose { node: a, stall: "Failed: x".into(), phase: "active".into(), at: 5 }).unwrap();
        assert!(task(&conn, a).unwrap().unwrap().diagnose);
        run_op(&conn, "autopilot", &Op::Diagnosed { node: a, cause: "Stuck.".into(), suggest: "Retry.".into(), tod: true, unknown: false, at: 6 }).unwrap();
        let held = task(&conn, a).unwrap().unwrap();
        assert!(!held.diagnose);
        assert_eq!(held.diagnosis.as_deref(), Some("Stuck. Suggested: Retry. (The cause is in the app, not the task.)"));
        // A fresh hold forgets it.
        apply(&conn, &Op::Put { node: a, group: UP_NEXT.into(), why: None, step: "again".into(), attempts: Some(0), at: 7 }).unwrap();
        assert_eq!(task(&conn, a).unwrap().unwrap().diagnosis, None);
        assert_eq!(task(&conn, a).unwrap().unwrap().group, UP_NEXT);
        assert!(apply(&conn, &Op::GiveBack { node: a, at: 5 }).is_err());
    }

    #[test]
    fn tasks_waiting_for_a_fix_are_released_together_and_one_is_tried_first() {
        let (conn, a, b) = conn();
        for (node, at) in [(a, 1), (b, 2)] {
            put(&conn, node, MOVING, at).unwrap();
            apply(&conn, &Op::Diagnose { node, stall: "Failed: x".into(), phase: "active".into(), at }).unwrap();
            let hold = Op::Hold { node, problem: "p".into(), build: "one s1".into(), step: "Waiting".into(), at };
            apply(&conn, &hold).unwrap();
        }
        assert!(apply(&conn, &Op::Diagnosed { node: a, cause: "x".into(), suggest: String::new(), tod: true, unknown: true, at: 3 }).is_err());
        apply(&conn, &Op::Try { node: a, build: "two s2".into(), at: 3 }).unwrap();
        let tried = task(&conn, a).unwrap().unwrap();
        assert_eq!((tried.group.as_str(), tried.trial_at, tried.problem.as_deref()), (UP_NEXT, Some(3), Some("p")));
        assert!(apply(&conn, &Op::Try { node: a, build: "two s2".into(), at: 3 }).is_err(), "no longer waiting");
        let moving = Op::Put { node: a, group: MOVING.into(), why: None, step: "x".into(), attempts: Some(1), at: 4 };
        apply(&conn, &moving).unwrap();
        assert_eq!(task(&conn, a).unwrap().unwrap().trial_at, Some(3), "moving it keeps the trial");
        apply(&conn, &Op::Solved { problem: "p".into(), build: "two s2".into(), at: 5 }).unwrap();
        let (a, b) = (task(&conn, a).unwrap().unwrap(), task(&conn, b).unwrap().unwrap());
        assert_eq!((a.group.as_str(), a.trial_at, a.problem), (MOVING, None, None), "the tried one goes on");
        assert_eq!((b.group.as_str(), b.attempts, b.problem, b.step.as_str()), (UP_NEXT, 0, None, "Fixed in tod two: up next"));
    }
}
