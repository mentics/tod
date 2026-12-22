//! The open incidents as the user sees them (`doc/redesign/status-bar.md`,
//! REQ-INCIDENT-01): what failed, the tasks parked on each, when it is tried
//! again, and Dismiss. Reads the store directly, so it says the same in the
//! app as in the daemon that parks and probes.

use anyhow::{Context as _, Result, bail};
use tod_store::{
    decisions::DecisionRepo,
    fleet::FleetStore,
    incidents::{self, Incident, Op},
    interview::{ACTOR_USER, InterviewCommand},
    outline::{DisplayTitle as _, repos::NodeRepo},
    rusqlite::Connection,
};
use uuid::Uuid;

/// A task an incident holds or asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub node: Uuid,
    pub title: String,
    /// What it was doing when it failed ("looking at GitHub").
    pub operation: String,
    /// Tried right now, to see whether the cause is over.
    pub trying: bool,
}

/// One open incident.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub id: Uuid,
    /// "GitHub auth failing".
    pub summary: String,
    /// Nothing waits on it: it is only said.
    pub notice: bool,
    pub first_seen: i64,
    pub last_seen: i64,
    /// Tries that failed since it opened.
    pub failed_tries: u32,
    pub next_try_at: Option<i64>,
    /// An agent session looks into it.
    pub investigating: bool,
    /// The task that carries the one request it made of the user, while open.
    pub asked_on: Option<Task>,
    /// The tasks parked on it, longest first.
    pub parked: Vec<Task>,
    /// The latest failure's own words.
    pub error: String,
}

impl Open {
    /// When it is tried again, in words, `now` being now (ms).
    pub fn next_try(&self, now: i64) -> String {
        let failed = match self.failed_tries {
            0 => String::new(),
            1 => ". 1 try failed".into(),
            n => format!(". {n} tries failed"),
        };
        if self.notice {
            return "Nothing waits on it, so it is not tried again".into();
        }
        if let Some(task) = self.parked.iter().find(|task| task.trying) {
            return format!("Trying it now on {}{failed}", task.title);
        }
        let when = match self.next_try_at.map(|at| (at - now + 59_999).div_euclid(60_000)) {
            None => return format!("No next try is set{failed}"),
            Some(minutes) if minutes <= 0 => "Due to be tried again now".to_string(),
            Some(minutes) if minutes < 60 => format!("Tried again in {minutes}m"),
            Some(minutes) => format!("Tried again in {}h {}m", minutes / 60, minutes % 60),
        };
        format!("{when}{failed}")
    }

    /// `node`'s place on it, when it is parked here.
    pub fn holds(&self, node: Uuid) -> Option<&Task> {
        self.parked.iter().find(|task| task.node == node)
    }
}

/// The open incidents, the ones that hold tasks first, then the newest.
pub fn open(conn: &Connection) -> Result<Vec<Open>> {
    let mut out = incidents::list_open(conn)
        .context("reading the open incidents")?
        .into_iter()
        .map(|incident| read(conn, incident))
        .collect::<Result<Vec<_>>>()?;
    out.sort_by_key(|open| (open.notice, std::cmp::Reverse(open.first_seen)));
    Ok(out)
}

fn read(conn: &Connection, incident: Incident) -> Result<Open> {
    let nodes = NodeRepo::new(conn);
    let title = |node: Uuid| -> Result<String> {
        // A deleted task takes its membership with it; an id is all there is to say of any other.
        Ok(nodes.get(node)?.map_or_else(|| node.to_string(), |found| found.display_title()))
    };
    // A probed task counts as resumed while it is tried: it is still held up by this.
    let parked = incidents::members(conn, incident.id)?
        .into_iter()
        .filter(|member| member.parked() || incident.probe_node == Some(member.node_id))
        .map(|member| {
            Ok(Task {
                node: member.node_id,
                title: title(member.node_id)?,
                operation: member.operation,
                trying: incident.probe_node == Some(member.node_id),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let asked_on = match incident.escalation_decision.map(|id| DecisionRepo::new(conn).get(id)).transpose()?.flatten() {
        Some(asked) if asked.status == "pending" => {
            Some(Task { node: asked.node_id, title: title(asked.node_id)?, operation: String::new(), trying: false })
        }
        _ => None,
    };
    let error = incident.samples.iter().max_by_key(|sample| sample.at).map(|sample| sample.error.clone()).unwrap_or_default();
    Ok(Open {
        id: incident.id,
        summary: incident.summary,
        notice: incident.notice,
        first_seen: incident.first_seen,
        last_seen: incident.last_seen,
        failed_tries: incident.probe_attempts,
        next_try_at: incident.next_probe_at,
        investigating: incident.status == incidents::STATUS_INVESTIGATING,
        asked_on,
        parked,
        error,
    })
}

/// The user says it is over, or not worth tracking: its request is withdrawn
/// and its parked tasks go on. One that ended meanwhile is said, not ignored.
pub fn dismiss(fleet: &FleetStore, incident: Uuid) -> Result<()> {
    let found = fleet.read(|conn| incidents::get(conn, incident))?;
    match found {
        None => bail!("there is no incident {incident}"),
        Some(found) if !found.is_open() => bail!("\u{201c}{}\u{201d} is already over", found.summary),
        Some(_) => {}
    }
    fleet
        .interview(ACTOR_USER, InterviewCommand::Incident(Op::Dismiss { incident, now: super::now_ms() }))
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(())
}
