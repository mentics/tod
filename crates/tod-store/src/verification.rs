//! Requirement verdicts: what a verification conversation's agent found when
//! it exercised one obligation against the running work.
//!
//! A plan exists to satisfy the node's obligations, so verification rules on
//! the obligations themselves, not only on the plan's steps: thirty verified
//! steps can still add up to a feature that does not work. The agent records
//! each verdict through `tod-cli verdicts`, always with the evidence — what
//! it ran and what it saw.
//!
//! The table is append-only. An obligation's latest row is its verdict; the
//! earlier rows are its history, which is what the `learn` retrospective
//! reads to see what failed along the way. Reimplementing a plan step reopens
//! the node's `verified` verdicts ([`VerdictRepo::reopen_verified`]): the
//! code they were earned against has changed.
//!
//! A verdict says how it was reached (`method`, one of [`VERDICT_METHODS`];
//! required for `verified`) and what was run (`ran`). A unit test or reading
//! the code shows what its author believed, not that the belief holds, so the
//! `obligations-verified` gate accepts `unit` and `static` only for an
//! obligation the design phase marked code-only ([`method_proves_live`]).

use crate::outline::repos::plan_steps::PHASE_ACTIVE;
use crate::outline::repos::{ObligationRepo, PlanStepRepo};
use crate::outline::repos::obligations::NodeObligation;
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use crate::review::normalize;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use uuid::Uuid;

/// Exercised, and it holds.
pub const VERDICT_VERIFIED: &str = "verified";
/// Exercised, and it does not hold.
pub const VERDICT_FAILED: &str = "failed";
/// A `verified` verdict the app withdrew because the code changed since.
pub const VERDICT_REOPENED: &str = "reopened";

/// What an agent may record.
/// An obligation no verdict has ruled on yet that a plan step satisfies.
pub const STANDING_PLANNED: &str = "planned";
/// An obligation no verdict has ruled on yet that no plan step satisfies.
pub const STANDING_NOT_PLANNED: &str = "not planned";
/// Every status [`ObligationStanding::listing_status`] gives, in the order a
/// list's filter shows them.
pub const LISTING_STATUSES: [&str; 5] = [
    STANDING_NOT_PLANNED,
    STANDING_PLANNED,
    VERDICT_REOPENED,
    VERDICT_FAILED,
    VERDICT_VERIFIED,
];
pub const AGENT_VERDICTS: [&str; 2] = [VERDICT_VERIFIED, VERDICT_FAILED];

/// Exercised against the real system: the live API, production read-only,
/// the running app driven the way its user meets it.
pub const METHOD_LIVE: &str = "live";
/// Run against a local database seeded with crafted data (plus a read-only
/// dry run against production, for a change that writes data).
pub const METHOD_LOCAL_DATA: &str = "local-data";
/// Read the code, or a static check (a type check, a lint, a grep).
pub const METHOD_STATIC: &str = "static";
/// Unit or integration tests with mocks or fakes.
pub const METHOD_UNIT: &str = "unit";
/// How a verdict may have been reached.
pub const VERDICT_METHODS: [&str; 4] = [METHOD_LIVE, METHOD_LOCAL_DATA, METHOD_STATIC, METHOD_UNIT];

/// Whether `method` exercised the running work against real or realistic
/// data, so it can verify an obligation that is not code-only.
pub fn method_proves_live(method: &str) -> bool {
    method == METHOD_LIVE || method == METHOD_LOCAL_DATA
}

/// `raw` as one of [`VERDICT_METHODS`], or an error naming them.
pub fn parse_method(raw: &str) -> Result<&'static str> {
    let wanted = raw.trim().to_ascii_lowercase().replace('_', "-");
    VERDICT_METHODS
        .iter()
        .find(|m| **m == wanted)
        .copied()
        .with_context(|| {
            format!("unknown method `{raw}` (expected {})", VERDICT_METHODS.join("|"))
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObligationVerdict {
    pub id: i64,
    /// The node being verified — not always the obligation's own node, since
    /// an inherited constraint is verified against each node it binds.
    pub node_id: Uuid,
    pub obligation_id: Uuid,
    pub conversation_id: Option<Uuid>,
    pub status: String,
    /// The evidence: what was run and what happened.
    pub evidence: String,
    /// How it was reached (one of [`VERDICT_METHODS`]); `None` for a
    /// `reopened` row, and for verdicts recorded before methods.
    pub method: Option<String>,
    /// What was run: the command, the request, the query.
    pub ran: Option<String>,
    pub created_at: i64,
}

impl ObligationVerdict {
    pub fn is_verified(&self) -> bool {
        self.status == VERDICT_VERIFIED
    }

    pub fn is_failed(&self) -> bool {
        self.status == VERDICT_FAILED
    }
}

/// How a verdict was reached: the method and what was run. Both are
/// optional here; [`VerdictRepo::record`] requires the method for `verified`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VerdictHow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<String>,
}

impl VerdictHow {
    /// `method`, with nothing said about what ran.
    pub fn method(method: &str) -> Self {
        Self {
            method: Some(method.to_string()),
            ran: None,
        }
    }

    /// `method` and what `ran`.
    pub fn ran(method: &str, ran: &str) -> Self {
        Self {
            method: Some(method.to_string()),
            ran: Some(ran.to_string()),
        }
    }
}

/// One of a node's own obligations and where verification stands on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObligationStanding {
    pub obligation: NodeObligation,
    /// `None` until verification has ruled on it.
    pub verdict: Option<ObligationVerdict>,
    /// The phase it is verified in: the later of where the obligation itself
    /// acts (`NodeObligation::acts_in`) and the latest phase of a plan step
    /// that satisfies it (`PlanStepRepo::obligation_phases`). An obligation
    /// only a `released` step delivers cannot be checked before the release.
    /// `design` for one the design phase carries out: verification does not
    /// rule on it (see [`Self::due_by`]).
    pub phase: String,
}

impl ObligationStanding {
    /// Whether it is owed a verdict by the time its node is in `state`. One
    /// that acts in `design` never is: the design obligations that carry it
    /// out are verified instead.
    pub fn due_by(&self, state: &str) -> bool {
        self.obligation.acts_in != crate::outline::ACTS_IN_DESIGN
            && crate::outline::repos::plan_steps::due_by(&self.phase, state)
    }

    pub fn is_verified(&self) -> bool {
        self.verdict.as_ref().is_some_and(ObligationVerdict::is_verified)
    }

    pub fn is_failed(&self) -> bool {
        self.verdict.as_ref().is_some_and(ObligationVerdict::is_failed)
    }

    /// Neither verified nor failed: never checked, or reopened since.
    pub fn is_unchecked(&self) -> bool {
        !self.is_verified() && !self.is_failed()
    }

    /// Verified, but by a method that did not exercise the running work, for
    /// an obligation that is not code-only: the gate rejects it
    /// (`obligations-verified`), so it is still owed a verdict.
    pub fn is_unproven_live(&self) -> bool {
        self.obligation.code_only.is_none()
            && self
                .verdict
                .as_ref()
                .filter(|v| v.is_verified())
                .is_some_and(|v| !v.method.as_deref().is_some_and(method_proves_live))
    }

    /// Owed a (new) verdict from Verify: [`Self::is_unchecked`] or
    /// [`Self::is_unproven_live`]. The one rule the gate, `lifecycle_next` and
    /// the Verify protocol share.
    pub fn needs_verdict(&self) -> bool {
        self.is_unchecked() || self.is_unproven_live()
    }

    /// What listings show as its status.
    pub fn status(&self) -> &str {
        match &self.verdict {
            Some(verdict) => &verdict.status,
            None => "unchecked",
        }
    }

    /// What an obligations list shows as its status: verification's verdict
    /// once it has one, otherwise whether a plan step (`planned`) satisfies it.
    pub fn listing_status(&self, planned: bool) -> &str {
        match &self.verdict {
            Some(verdict) => &verdict.status,
            None if planned => STANDING_PLANNED,
            None => STANDING_NOT_PLANNED,
        }
    }
}

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS obligation_verdicts (
        id              INTEGER PRIMARY KEY AUTOINCREMENT,
        node_id         BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        obligation_id   BLOB NOT NULL REFERENCES node_obligations(id) ON DELETE CASCADE,
        conversation_id BLOB REFERENCES conversations(id) ON DELETE SET NULL,
        status          TEXT NOT NULL CHECK (status IN ('verified','failed','reopened')),
        evidence        TEXT NOT NULL,
        created_at      INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_obligation_verdicts_node
        ON obligation_verdicts(node_id, obligation_id, id);
";

const COLUMNS: &str =
    "id, node_id, obligation_id, conversation_id, status, evidence, created_at, method, ran";

pub struct VerdictRepo<'a> {
    conn: &'a Connection,
}

impl<'a> VerdictRepo<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Record the agent's verdict on `obligation_id` as it holds for
    /// `node_id`. Evidence is required either way: a verdict nobody can
    /// retrace is a guess. A `verified` one also needs its `method`.
    pub fn record(
        &self,
        node_id: Uuid,
        obligation_id: Uuid,
        conversation_id: Option<Uuid>,
        status: &str,
        evidence: &str,
        how: &VerdictHow,
    ) -> Result<ObligationVerdict> {
        let status = normalize(status, &AGENT_VERDICTS, "status")?;
        let evidence = evidence.trim();
        if evidence.is_empty() {
            bail!("a verdict needs evidence: what you ran and what happened");
        }
        let method = how.method.as_deref().map(parse_method).transpose()?;
        if status == VERDICT_VERIFIED && method.is_none() {
            bail!(
                "a `verified` verdict needs its method (one of {}): how you showed it holds",
                VERDICT_METHODS.join("|")
            );
        }
        let ran = how.ran.as_deref().map(str::trim).filter(|r| !r.is_empty());
        self.insert(node_id, obligation_id, conversation_id, status, evidence, method, ran)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        node_id: Uuid,
        obligation_id: Uuid,
        conversation_id: Option<Uuid>,
        status: &str,
        evidence: &str,
        method: Option<&str>,
        ran: Option<&str>,
    ) -> Result<ObligationVerdict> {
        self.conn.execute(
            "INSERT INTO obligation_verdicts
             (node_id, obligation_id, conversation_id, status, evidence, created_at, method, ran)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                uuid_to_blob(node_id),
                uuid_to_blob(obligation_id),
                conversation_id.map(uuid_to_blob),
                status,
                evidence,
                now_ms(),
                method,
                ran,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM obligation_verdicts WHERE id = ?1"),
                params![id],
                map_row,
            )
            .context("verdict vanished after insert")
    }

    /// Withdraw every `verified` verdict on `node_id`, because its code
    /// changed. Failed verdicts stay: they are what sent the node back.
    pub fn reopen_verified(&self, node_id: Uuid, why: &str) -> Result<usize> {
        let verified: Vec<Uuid> = self
            .latest_for_node(node_id)?
            .into_values()
            .filter(ObligationVerdict::is_verified)
            .map(|v| v.obligation_id)
            .collect();
        for obligation_id in &verified {
            self.insert(node_id, *obligation_id, None, VERDICT_REOPENED, why, None, None)?;
        }
        Ok(verified.len())
    }

    /// [`Self::reopen_verified`] for only `obligations`: each one whose
    /// current verdict on `node_id` is `verified` is reopened, the rest left
    /// as they are. Returns how many were reopened.
    pub fn reopen_verified_of(&self, node_id: Uuid, obligations: &[Uuid], why: &str) -> Result<usize> {
        let latest = self.latest_for_node(node_id)?;
        let mut reopened = 0;
        for obligation_id in obligations {
            if latest.get(obligation_id).is_some_and(ObligationVerdict::is_verified) {
                self.insert(node_id, *obligation_id, None, VERDICT_REOPENED, why, None, None)?;
                reopened += 1;
            }
        }
        Ok(reopened)
    }

    /// Withdraw the current verdict on each of `obligations` for `node_id`,
    /// whatever it is, with `why`: the evidence evaluator found it does not
    /// show what it claims, so verification rules on it again. One already
    /// reopened is left as it is; one with no verdict is an error.
    pub fn reopen_these(&self, node_id: Uuid, obligations: &[Uuid], why: &str) -> Result<usize> {
        let latest = self.latest_for_node(node_id)?;
        let mut reopened = 0;
        for obligation_id in obligations {
            match latest.get(obligation_id) {
                Some(v) if v.status != VERDICT_REOPENED => {
                    self.insert(node_id, *obligation_id, None, VERDICT_REOPENED, why, None, None)?;
                    reopened += 1;
                }
                Some(_) => {}
                None => bail!(
                    "obligation {obligation_id} has no verdict on node {node_id} to reopen"
                ),
            }
        }
        Ok(reopened)
    }

    /// Withdraw every `verified` verdict on `obligation_id`, on whichever
    /// node recorded it, because its wording changed: what was verified was
    /// the old requirement.
    pub fn reopen_obligation(&self, obligation_id: Uuid, why: &str) -> Result<usize> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM obligation_verdicts WHERE obligation_id = ?1 ORDER BY id"
        ))?;
        let mut latest: HashMap<Uuid, ObligationVerdict> = HashMap::new();
        for verdict in stmt.query_map(params![uuid_to_blob(obligation_id)], map_row)? {
            let verdict = verdict?;
            latest.insert(verdict.node_id, verdict);
        }
        let verified: Vec<Uuid> = latest
            .into_values()
            .filter(ObligationVerdict::is_verified)
            .map(|v| v.node_id)
            .collect();
        for node_id in &verified {
            self.insert(*node_id, obligation_id, None, VERDICT_REOPENED, why, None, None)?;
        }
        Ok(verified.len())
    }

    /// Each obligation's current verdict for `node_id`, by obligation.
    pub fn latest_for_node(&self, node_id: Uuid) -> Result<HashMap<Uuid, ObligationVerdict>> {
        let mut latest = HashMap::new();
        for verdict in self.history_for_node(node_id)? {
            latest.insert(verdict.obligation_id, verdict);
        }
        Ok(latest)
    }

    /// The obligations verification must rule on before `node_id` can leave
    /// `verifying` — its own requirements and constraints — each with its
    /// current verdict. Inherited constraints may be given verdicts too, but
    /// which of them apply is the agent's judgement, so none is demanded.
    pub fn standings(&self, node_id: Uuid) -> Result<Vec<ObligationStanding>> {
        let mut latest = self.latest_for_node(node_id)?;
        let mut phases = PlanStepRepo::new(self.conn).obligation_phases(node_id)?;
        Ok(ObligationRepo::new(self.conn)
            .list_for_node(node_id)?
            .into_iter()
            .map(|obligation| {
                let by_steps = phases
                    .remove(&obligation.id)
                    .unwrap_or_else(|| PHASE_ACTIVE.to_string());
                ObligationStanding {
                    verdict: latest.remove(&obligation.id),
                    phase: later_phase(&obligation.acts_in, by_steps),
                    obligation,
                }
            })
            .collect())
    }

    /// Every verdict recorded for `node_id`, oldest first.
    pub fn history_for_node(&self, node_id: Uuid) -> Result<Vec<ObligationVerdict>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM obligation_verdicts WHERE node_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt
            .query_map(params![uuid_to_blob(node_id)], map_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

/// Where an obligation is verified: the later of where it acts and where its
/// plan steps are done. One acting in `design` stays there: its steps, if it
/// has any, do not make it verifiable.
fn later_phase(acts_in: &str, by_steps: String) -> String {
    use crate::outline::repos::plan_steps::due_by;
    if acts_in == crate::outline::ACTS_IN_DESIGN || !due_by(acts_in, &by_steps) {
        acts_in.to_string()
    } else {
        by_steps
    }
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ObligationVerdict> {
    let conversation_id: Option<Vec<u8>> = row.get(3)?;
    Ok(ObligationVerdict {
        id: row.get(0)?,
        node_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
        obligation_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(2)?)?,
        conversation_id: conversation_id
            .as_deref()
            .map(blob_to_uuid_sql)
            .transpose()?,
        status: row.get(4)?,
        evidence: row.get(5)?,
        created_at: row.get(6)?,
        method: row.get(7)?,
        ran: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::outline::repos::plan_steps::{STATUS_IMPLEMENTED, STATUS_VERIFIED};
    use crate::outline::repos::{NodeRepo, ObligationRepo, PlanStepRepo};

    struct Fx {
        dir: std::path::PathBuf,
        conn: Connection,
        node: Uuid,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn setup() -> Fx {
        let dir = tod_test_util::scratch_dir(format!("tod-verdicts-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(node, "verified", "Verified")
            .unwrap();
        Fx { dir, conn, node }
    }

    fn obligation(fx: &Fx, body: &str) -> Uuid {
        let id = Uuid::new_v4();
        ObligationRepo::new(&fx.conn)
            .insert_at(id, fx.node, "requirement", usize::MAX, None, body, "requirements")
            .unwrap();
        id
    }

    #[test]
    fn the_latest_verdict_is_the_current_one_and_the_rest_is_history() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let syncs = obligation(&fx, "Tickets sync");
        repo.record(fx.node, syncs, None, "Failed", "Ran the app: no tickets appear.", &VerdictHow::default())
            .unwrap();
        repo.record(fx.node, syncs, None, "verified", "Ran the app: 3 tickets listed.", &VerdictHow::method("live"))
            .unwrap();
        let latest = repo.latest_for_node(fx.node).unwrap();
        assert!(latest[&syncs].is_verified());
        let history: Vec<_> = repo
            .history_for_node(fx.node)
            .unwrap()
            .into_iter()
            .map(|v| v.status)
            .collect();
        assert_eq!(history, [VERDICT_FAILED, VERDICT_VERIFIED]);
    }

    /// A `verified` verdict says how it was shown; a `failed` one need not.
    /// The method and what ran are kept with it.
    #[test]
    fn a_verified_verdict_needs_its_method() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let syncs = obligation(&fx, "Tickets sync");
        let err = repo
            .record(fx.node, syncs, None, "verified", "Ran it: 3 tickets.", &VerdictHow::default())
            .unwrap_err();
        assert!(format!("{err:#}").contains("needs its method"), "{err:#}");
        let err = repo
            .record(fx.node, syncs, None, "verified", "Ran it.", &VerdictHow::method("vibes"))
            .unwrap_err();
        assert!(format!("{err:#}").contains("live"), "{err:#}");
        repo.record(fx.node, syncs, None, "failed", "Ran it: none.", &VerdictHow::default())
            .unwrap();
        let verdict = repo
            .record(
                fx.node,
                syncs,
                None,
                "verified",
                "3 tickets listed.",
                &VerdictHow::ran("local-data", "cargo run -- sync --db seeded.db"),
            )
            .unwrap();
        assert_eq!(verdict.method.as_deref(), Some("local-data"));
        assert_eq!(verdict.ran.as_deref(), Some("cargo run -- sync --db seeded.db"));
        assert!(method_proves_live("live") && method_proves_live("local-data"));
        assert!(!method_proves_live("unit") && !method_proves_live("static"));
    }

    /// The evidence evaluator's reopening withdraws exactly the verdicts it
    /// names, so verification owes them again.
    #[test]
    fn reopening_named_verdicts_makes_them_owed_again() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let a = obligation(&fx, "Tickets sync");
        let b = obligation(&fx, "Errors are shown");
        for id in [a, b] {
            repo.record(fx.node, id, None, "verified", "Ran it.", &VerdictHow::method("live"))
                .unwrap();
        }
        assert_eq!(repo.reopen_these(fx.node, &[a], "unit test only").unwrap(), 1);
        let standings = repo.standings(fx.node).unwrap();
        let of = |id: Uuid| standings.iter().find(|s| s.obligation.id == id).unwrap();
        assert!(of(a).is_unchecked(), "{:?}", of(a).status());
        assert!(!of(b).is_unchecked());
    }

    #[test]
    fn a_verdict_needs_evidence_and_a_status_an_agent_may_give() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let syncs = obligation(&fx, "Tickets sync");
        assert!(repo.record(fx.node, syncs, None, "verified", "  ", &VerdictHow::method("live")).is_err());
        assert!(repo.record(fx.node, syncs, None, "reopened", "why", &VerdictHow::default()).is_err());
    }

    /// Reimplementing a step withdraws what was verified against the old
    /// code, and leaves the failures that sent the node back.
    #[test]
    fn implementing_a_step_again_reopens_verified_verdicts() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let holds = obligation(&fx, "Holds");
        let broken = obligation(&fx, "Broken");
        repo.record(fx.node, holds, None, "verified", "Saw it work.", &VerdictHow::method("live")).unwrap();
        repo.record(fx.node, broken, None, "failed", "Saw it fail.", &VerdictHow::default()).unwrap();
        let steps = PlanStepRepo::new(&fx.conn);
        let step = Uuid::new_v4();
        steps.insert_at(step, fx.node, 0, "Build it").unwrap();
        steps.update_status(step, STATUS_VERIFIED, None, None).unwrap();
        assert!(repo.latest_for_node(fx.node).unwrap()[&holds].is_verified());
        steps.update_status(step, STATUS_IMPLEMENTED, None, None).unwrap();
        let latest = repo.latest_for_node(fx.node).unwrap();
        assert_eq!(latest[&holds].status, VERDICT_REOPENED);
        assert!(latest[&broken].is_failed());
    }

    /// Code changed after verification (a fix): every verified step and
    /// verdict is withdrawn, the failures that prompted the change stay, and
    /// a step's note survives.
    #[test]
    fn reopening_verification_withdraws_verified_steps_and_verdicts() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let holds = obligation(&fx, "Holds");
        let broken = obligation(&fx, "Broken");
        repo.record(fx.node, holds, None, "verified", "Saw it work.", &VerdictHow::method("live")).unwrap();
        repo.record(fx.node, broken, None, "failed", "Saw it fail.", &VerdictHow::default()).unwrap();
        let steps = PlanStepRepo::new(&fx.conn);
        let (checked, failing) = (Uuid::new_v4(), Uuid::new_v4());
        steps.insert_at(checked, fx.node, 0, "Build it").unwrap();
        steps.insert_at(failing, fx.node, 1, "Wire it").unwrap();
        steps
            .update_status(checked, STATUS_VERIFIED, Some("Ran it."), None)
            .unwrap();
        steps
            .update_status(failing, crate::outline::repos::plan_steps::STATUS_FAILED, Some("Broken."), None)
            .unwrap();

        let reopened = steps.reopen_verification(fx.node, "Fixed since.").unwrap();
        assert_eq!(reopened, (1, 1));
        let now = steps.list_for_node(fx.node).unwrap();
        let status = |id| now.iter().find(|s| s.id == id).unwrap();
        assert_eq!(status(checked).status, STATUS_IMPLEMENTED);
        assert_eq!(status(checked).note.as_deref(), Some("Ran it."));
        assert_eq!(status(failing).status, crate::outline::repos::plan_steps::STATUS_FAILED);
        let latest = repo.latest_for_node(fx.node).unwrap();
        assert_eq!(latest[&holds].status, VERDICT_REOPENED);
        assert_eq!(latest[&holds].evidence, "Fixed since.");
        assert!(latest[&broken].is_failed());
        // Nothing left to withdraw.
        assert_eq!(steps.reopen_verification(fx.node, "Again.").unwrap(), (0, 0));
    }

    /// Rewording an obligation withdraws its `verified` verdict and no other.
    #[test]
    fn rewording_an_obligation_reopens_its_verdict() {
        let fx = setup();
        let repo = VerdictRepo::new(&fx.conn);
        let reworded = obligation(&fx, "Old wording");
        let untouched = obligation(&fx, "Untouched");
        repo.record(fx.node, reworded, None, "verified", "Saw it work.", &VerdictHow::method("live")).unwrap();
        repo.record(fx.node, untouched, None, "verified", "Saw it work.", &VerdictHow::method("live")).unwrap();
        ObligationRepo::new(&fx.conn)
            .update_body(reworded, "New wording")
            .unwrap();
        let latest = repo.latest_for_node(fx.node).unwrap();
        assert_eq!(latest[&reworded].status, VERDICT_REOPENED);
        assert!(latest[&untouched].is_verified());
    }
}
