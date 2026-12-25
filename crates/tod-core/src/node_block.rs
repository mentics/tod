//! A node blocked on another node (gap 172; `tod_store::node_blocks`), the
//! policy half.
//!
//! The store says what is blocked on what; this module is what the autopilot,
//! the daemon and `tod_core::next_actor` ask. A blocked node takes **no agent
//! step** when an applicable blocker has yet to ship: the autopilot's
//! guard ([`guard`], called at the top of every run and at every step
//! boundary, so a block recorded mid-run stops it at the next one) ends the
//! run as a wait that names the blocker. When the blocker ships the guard
//! clears the block itself (noted in the node's Activity) and the run goes
//! on; the daemon's tick does not wait for the fallback timer, it starts the
//! run of every blocked node whose blocker has shipped ([`clearable`]).
//!
//! A release prerequisite applies from verification through PR review.
//! A blocker that was deleted, or that has no lifecycle and so can never be
//! released, is an error for the user (the run stops with it), never a block
//! that waits forever or one that quietly goes away.

use tod_store::outline::DisplayTitle as _;
use crate::autopilot::Outcome;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use tod_store::fleet::FleetStore;
use tod_store::interview::InterviewCommand;
use tod_store::node_blocks::{self, NodeBlock};
use tod_store::node_timeline::{KIND_NOTE, TimelineEntry};
use tod_store::outline::repos::NodeRepo;
use uuid::Uuid;

const ACTOR: &str = node_blocks::CLEARED_BY_AUTOPILOT;

/// How long a blocked run's wait lasts when nothing wakes it sooner. The
/// daemon's tick starts it as soon as the blocker ships ([`clearable`]), so
/// this is only the fallback that keeps it from reading as overdue.
pub const RECHECK_MS: i64 = 2 * 60_000;

pub use tod_store::node_blocks::shipped;

/// What a block's blocker is, as the views and the guard read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub block: NodeBlock,
    /// The blocker as a person names it: its slug (the ticket) and title.
    pub label: String,
    /// The blocker's lifecycle state; `None` when it has none (or the node is
    /// gone: see [`Blocker::missing`]).
    pub state: Option<String>,
    /// The blocker node no longer exists.
    pub missing: bool,
    /// This database is a cloud supervisor's slice (`tod_store::sync::slice`),
    /// which holds no other node: the blocker is not there to be read, so its
    /// state is not known here. The user's machine resolves the block (the
    /// daemon's `blocked_pass` clears it when the blocker ships and wakes the
    /// supervisor), and until then the node waits; it is never an error.
    pub unknown: bool,
}

impl Blocker {
    pub fn applies(&self, state: &str) -> bool {
        !self.block.for_review || review_phase(state)
    }

    /// The block holds: the blocker exists, has a lifecycle and has not shipped.
    pub fn holds(&self) -> bool {
        self.unknown || self.state.as_deref().is_some_and(|state| !shipped(state))
    }

    /// The blocker shipped: the block is satisfied.
    pub fn satisfied(&self) -> bool {
        self.state.as_deref().is_some_and(shipped)
    }

    /// What the wait says, in words.
    pub fn what(&self) -> String {
        let requirement = if self.block.for_review {
            "required before verification and review"
        } else {
            "blocked on"
        };
        format!("{requirement}: {} must be released ({})", self.label, self.block.reason)
    }

    /// Why the block can never be satisfied, when it cannot.
    pub fn broken(&self) -> Option<String> {
        if self.unknown {
            None
        } else if self.missing {
            Some(format!(
                "blocked on {}, which no longer exists; unblock it or block it on another node ({})",
                self.label, self.block.reason
            ))
        } else if self.state.is_none() {
            Some(format!(
                "blocked on {}, which has no lifecycle and so is never released; unblock it ({})",
                self.label, self.block.reason
            ))
        } else {
            None
        }
    }
}

fn describe(conn: &rusqlite::Connection, block: NodeBlock) -> Result<Blocker> {
    let nodes = NodeRepo::new(conn);
    let node = nodes.get(block.blocked_on_node_id)?;
    let state = if let Some(issue) = &block.linear_issue
        && nodes.get_ticket_id(block.blocked_on_node_id)?.as_deref() != Some(issue)
    {
        None
    } else {
        nodes.get_lifecycle(block.blocked_on_node_id)?
    };
    let (label, missing) = match node {
        Some(node) => {
            // The ticket names it, else its slug does.
            let label = if node.ticket.is_some() { node.display_title() } else { format!("{} ({})", node.slug, node.title) };
            (label, false)
        }
        None => (block.linear_issue.clone().unwrap_or_else(|| block.blocked_on_node_id.to_string()), true),
    };
    let unknown = (block.linear_issue.is_some() && state.is_none())
        || (missing && tod_store::sync::slice::slice_info(conn)?.is_some());
    Ok(Blocker { block, label, state, missing: missing && !unknown, unknown })
}

/// Release prerequisites start holding work when implementation enters verification.
fn review_phase(state: &str) -> bool {
    matches!(state, "verifying" | "review" | "pr" | "pr_draft" | "pr_review" | "approved")
}

pub fn blockers_of(conn: &rusqlite::Connection, node: Uuid) -> Result<Vec<Blocker>> {
    node_blocks::active_blocks(conn, node)?.into_iter().map(|block| describe(conn, block)).collect()
}

/// Whether a prerequisite that has yet to ship holds `node` in the state it is
/// in: its run then waits on that ([`guard`]), and so does its standing
/// (`next_actor`), whatever the run last ended on.
pub fn held(conn: &rusqlite::Connection, node: Uuid) -> Result<bool> {
    let state = NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default();
    Ok(blockers_of(conn, node)?.iter().any(|b| b.applies(&state) && b.holds()))
}

pub fn blockers_for_nodes(conn: &rusqlite::Connection, nodes: &[Uuid]) -> Result<HashMap<Uuid, Vec<Blocker>>> {
    let nodes: HashSet<_> = nodes.iter().copied().collect();
    let mut out: HashMap<Uuid, Vec<Blocker>> = HashMap::new();
    for block in node_blocks::list_active(conn)? {
        if nodes.contains(&block.node_id) {
            out.entry(block.node_id).or_default().push(describe(conn, block)?);
        }
    }
    Ok(out)
}

pub fn pending_detail<'a>(blocks: impl IntoIterator<Item = &'a Blocker>) -> Option<String> {
    let waiting: Vec<_> = blocks.into_iter().filter(|b| !b.satisfied())
        .map(|b| b.broken().unwrap_or_else(|| b.what())).collect();
    (!waiting.is_empty()).then(|| waiting.join("\n"))
}

fn applicable_blocks(fleet: &FleetStore, node: Uuid) -> Result<Vec<Blocker>> {
    fleet.read(|conn| {
        let state = NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default();
        Ok(blockers_of(conn, node)?.into_iter().filter(|b| b.applies(&state)).collect())
    })
}

/// The nodes with at least one prerequisite ready to clear.
pub fn clearable(fleet: &FleetStore) -> Result<Vec<Uuid>> {
    fleet.read(|conn| {
        let mut out = HashSet::new();
        for block in node_blocks::list_active(conn)? {
            let node = block.node_id;
            let state = NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default();
            let blocker = describe(conn, block)?;
            if blocker.applies(&state) && blocker.satisfied() {
                out.insert(node);
            }
        }
        Ok(out.into_iter().collect())
    })
}

pub fn broken(fleet: &FleetStore) -> Result<Vec<(Uuid, String)>> {
    fleet.read(|conn| {
        let mut out = Vec::new();
        for block in node_blocks::list_active(conn)? {
            let node = block.node_id;
            let state = NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default();
            let blocker = describe(conn, block)?;
            if blocker.applies(&state) && let Some(reason) = blocker.broken() {
                out.push((node, reason));
            }
        }
        Ok(out)
    })
}

/// What one [`CloudBlocks::step`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudStep {
    /// Nothing to do (not blocked, or the blocker has not shipped).
    Idle,
    /// Another thread is already working on this node.
    Busy,
    /// The block was cleared (or had been) and the supervisor was woken.
    Woken,
    /// The block can never be satisfied: the node's run state now says so
    /// (`run_state::runner_failed`, which `next_actor` shows as the user's),
    /// the block kept.
    Broken(String),
}

/// The user-side resolution of blocks on nodes a cloud supervisor runs (gaps
/// 172, 173). The supervisor's database is a slice that holds no other node,
/// so it can neither see the blocker ship (it waits) nor see it deleted (it
/// waits too): this machine, which holds every node, does both, one step per
/// node at a time.
///
/// - A satisfied block is cleared (the row syncs down) and the supervisor
///   woken. The clear comes first because the wake carries it. A wake that
///   fails leaves the node **owed** a wake: the block is gone, so it would
///   never be found clearable again, and the owed set makes every later
///   step retry just the wake until it succeeds. The set is in memory: after
///   a restart the failed wake is not retried, but the node is `runner_failed`
///   (`cloud_sync::wake_node_requesting`) and the user's Resume wakes it.
/// - A broken block is recorded on the node as a stop naming the blocker
///   (`runner_failed`, as an unreachable supervisor is), the block kept;
///   `run_state::record` writes nothing when it is unchanged, so a tick that
///   finds it again is quiet.
#[derive(Default)]
pub struct CloudBlocks {
    busy: Mutex<HashSet<Uuid>>,
    wake_owed: Mutex<HashMap<Uuid, Owed>>,
}

/// A wake owed to a node: how often it failed and when it may be tried again.
#[derive(Default, Clone, Copy)]
struct Owed {
    failures: u32,
    next_at_ms: i64,
}

/// The first retry gap of a failed wake; it doubles, up to [`WAKE_RETRY_MAX_MS`].
pub const WAKE_RETRY_FIRST_MS: i64 = 10_000;
/// The longest gap between wake retries.
pub const WAKE_RETRY_MAX_MS: i64 = 10 * 60_000;
/// After this many failed wakes the node is no longer retried (its sandbox or
/// the node is gone): it stays `runner_failed` for the user's Resume.
pub const WAKE_RETRY_LIMIT: u32 = 12;

fn retry_gap_ms(failures: u32) -> i64 {
    (WAKE_RETRY_FIRST_MS << failures.saturating_sub(1).min(16)).min(WAKE_RETRY_MAX_MS)
}

struct BusyGuard<'a>(&'a CloudBlocks, Uuid);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.busy.lock().expect("busy").remove(&self.1);
    }
}

impl CloudBlocks {
    /// The nodes worth a [`step`](Self::step): satisfied blocks, broken
    /// ones, and the nodes owed a wake. The caller keeps those whose runner
    /// is a supervisor.
    pub fn candidates(&self, fleet: &FleetStore) -> Result<Vec<Uuid>> {
        self.candidates_at(fleet, tod_store::outline::uuid_blob::now_ms())
    }

    /// [`candidates`](Self::candidates) at `now_ms`: a node owed a wake is
    /// included only once its backoff has passed.
    pub fn candidates_at(&self, fleet: &FleetStore, now_ms: i64) -> Result<Vec<Uuid>> {
        let mut out = clearable(fleet)?;
        out.extend(broken(fleet)?.into_iter().map(|(node, _)| node));
        out.extend(
            self.wake_owed.lock().expect("owed").iter().filter(|(_, o)| o.next_at_ms <= now_ms).map(|(n, _)| *n),
        );
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Whether a wake is still owed to `node`.
    pub fn owes_wake(&self, node: Uuid) -> bool {
        self.wake_owed.lock().expect("owed").contains_key(&node)
    }

    /// Drops the wake owed to `node`, for a node that no longer runs in a
    /// cloud sandbox (migrated to this machine).
    pub fn forget(&self, node: Uuid) {
        self.wake_owed.lock().expect("owed").remove(&node);
    }

    /// Does what `node` needs, calling `wake` to start its supervisor. An
    /// error (reading the store, clearing, or the wake) is returned for the
    /// caller to log; a failed wake is remembered and retried by the next
    /// step.
    pub fn step(&self, fleet: &FleetStore, node: Uuid, wake: &mut dyn FnMut(Uuid) -> Result<()>) -> Result<CloudStep> {
        if !self.busy.lock().expect("busy").insert(node) {
            return Ok(CloudStep::Busy);
        }
        let _guard = BusyGuard(self, node);
        if !self.owes_wake(node) {
            if let Some(reason) = applicable_blocks(fleet, node)?.iter().find_map(Blocker::broken) {
                let draft = crate::run_state::runner_failed(&reason);
                crate::run_state::record(fleet, node, draft, "app")?;
                return Ok(CloudStep::Broken(reason));
            }
            if !clear_if_shipped(fleet, node)? || applicable_blocks(fleet, node)?.iter().any(Blocker::holds) {
                return Ok(CloudStep::Idle);
            }
            self.wake_owed.lock().expect("owed").insert(node, Owed::default());
        }
        match wake(node) {
            Ok(()) => {
                self.wake_owed.lock().expect("owed").remove(&node);
                Ok(CloudStep::Woken)
            }
            Err(err) => {
                let now = tod_store::outline::uuid_blob::now_ms();
                let mut owed = self.wake_owed.lock().expect("owed");
                let entry = owed.entry(node).or_default();
                entry.failures += 1;
                if entry.failures >= WAKE_RETRY_LIMIT {
                    let failures = entry.failures;
                    owed.remove(&node);
                    return Err(err.context(format!(
                        "wake the supervisor of a node whose block was cleared: {failures} attempts failed, giving up (the node stays failed; Resume it)"
                    )));
                }
                entry.next_at_ms = now + retry_gap_ms(entry.failures);
                Err(err.context("wake the supervisor of a node whose block was cleared (retried with backoff)"))
            }
        }
    }
}

/// The autopilot's guard, the one place that decides a blocked node takes no
/// step. `None`: the node is free to go on (not blocked, or the block just
/// cleared). `Some`: the run ends with this outcome, a wait naming the
/// blocker, or a stop with the error when the block can never be satisfied.
pub fn guard(fleet: &FleetStore, node: Uuid) -> Result<Option<Outcome>> {
    clear_if_shipped(fleet, node)?;
    let blockers = applicable_blocks(fleet, node)?;
    if let Some(reason) = blockers.iter().find_map(Blocker::broken) {
        return Ok(Some(Outcome::Stopped { reason }));
    }
    Ok(pending_detail(&blockers).map(|what| Outcome::Waiting {
        what,
        due_at_ms: tod_store::outline::uuid_blob::now_ms() + RECHECK_MS,
    }))
}

/// Clear each satisfied prerequisite and preserve any that still hold.
pub fn clear_if_shipped(fleet: &FleetStore, node: Uuid) -> Result<bool> {
    let blockers = fleet.read(|conn| blockers_of(conn, node))?;
    let mut cleared = false;
    for blocker in blockers.iter().filter(|b| b.satisfied()) {
        clear_satisfied(fleet, node, blocker)?;
        cleared = true;
    }
    Ok(cleared)
}

/// Clears a block whose blocker shipped, and says so in the node's Activity.
fn clear_satisfied(fleet: &FleetStore, node: Uuid, blocker: &Blocker) -> Result<()> {
    fleet
        .interview(ACTOR, InterviewCommand::ClearNodeBlock { node_id: node, block_id: blocker.block.id })
        .map_err(|e| anyhow::anyhow!("clear the block of {node} on {}: {e}", blocker.label))?;
    let phase = fleet.read(|conn| Ok(NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default()))?;
    let state = blocker.state.as_deref().unwrap_or("released");
    let entry = TimelineEntry::new(
        node,
        KIND_NOTE,
        &phase,
        format!("Unblocked: {} is {state}", blocker.label),
        false,
        format!("{} (blocked because: {})", blocker.label, blocker.block.reason),
    );
    fleet.enqueue(tod_store::fleet::FleetMutation::RecordTimeline(Box::new(entry)))?;
    fleet.writer().flush()?;
    Ok(())
}

