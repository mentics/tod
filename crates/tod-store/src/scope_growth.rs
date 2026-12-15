//! The request a phase whose evaluation does not converge files, and what
//! answering it does (`doc/lifecycle/phase-agents.md`, "Scope growth").
//!
//! When independent evaluation keeps rejecting a phase, either at the round
//! limit or because the phase's work keeps growing round after round (the
//! autopilot's tripwire, `tod_core::autopilot`), the run stops and tod files
//! one pending request on the node (protocol [`PROTOCOL`]) with two options:
//!
//! - [`NARROW`]: the task is kept to what its details and requirements name.
//!   Picking it writes one constraint obligation in the user's name
//!   ([`SCOPE_CONSTRAINT`]), so no phase agent or evaluator may require what
//!   it rules out, and the phase agent trims the work to it.
//! - [`KEEP`]: the larger scope is the user's choice; the phase goes on.
//!
//! Either answer gives the phase a fresh set of evaluation rounds: the
//! autopilot counts rejections only from the latest answer
//! ([`answered_at`]). The request is the app's own, never triaged, and only
//! one is open per node.

use crate::decisions::{DecisionRepo, NewDecision, REASON_OTHER};
use crate::outline::repos::ObligationRepo;
use crate::outline::repos::obligations::{
    ACTS_IN_DESIGN, AUTHORITY_USER, KIND_CONSTRAINT, NodeObligation,
};
use crate::outline::uuid_blob::uuid_to_blob;
use anyhow::Result;
use rusqlite::{Connection, params};
use uuid::Uuid;

/// The `protocol` the request is recorded with.
pub const PROTOCOL: &str = "scope_growth";
/// Option 1: keep the task to its own scope.
pub const NARROW: &str = "Narrow it to what the task asks";
/// Option 2: the larger scope stands.
pub const KEEP: &str = "Keep the larger scope and continue";

/// The constraint [`NARROW`] writes, in the user's name.
pub const SCOPE_CONSTRAINT: &str = "Scope (the user's decision): this task does only what its details and \
requirements name. Do not add, or require, a new component, service or job; a new role, identity or \
permission; a new or changed workflow, deploy or CI path; a change to a scheduled job or an external \
system; or new durable state (tables, receipts, leases, markers) that they do not name. Meet a risk with \
an operational control (pause a job, run in a window, a person checks the result) or record it as an \
accepted risk. Remove machinery earlier revisions added that this rules out.";

/// What the run saw, for the request's wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Growth {
    /// The lifecycle state whose phase is not converging.
    pub phase: String,
    /// Independent rejections in this set of rounds.
    pub rounds: usize,
    /// Size of the phase's work (its certified inputs, in characters) at the
    /// first ready of this set of rounds, and at the latest.
    pub from_chars: usize,
    pub to_chars: usize,
    /// What the evaluator asked for last.
    pub fixes: Vec<String>,
}

/// The request's question: one wording for every node.
pub fn question(growth: &Growth) -> String {
    let fixes: String = growth.fixes.iter().map(|f| format!("\n- {f}")).collect();
    format!(
        "Independent evaluation rejected {phase} {rounds} times, and the work grew from {from} to {to} \
         characters while it did. The latest fixes asked for:{fixes}\n\n\
         Keep the task to what it asks (tod adds a scope constraint in your name, and the phase agent \
         trims the work to it), or keep the larger scope and let the phase go on?",
        phase = growth.phase,
        rounds = growth.rounds,
        from = growth.from_chars,
        to = growth.to_chars,
    )
}

/// The request, as the autopilot asks it (`InterviewCommand::AskDecision`
/// with protocol [`PROTOCOL`]).
pub fn new_decision(growth: &Growth) -> NewDecision {
    NewDecision {
        question: question(growth),
        options: vec![NARROW.to_string(), KEEP.to_string()],
        reason: REASON_OTHER.to_string(),
        ..Default::default()
    }
}

/// Whether one of these requests is open on the node.
pub fn is_open(conn: &Connection, node: Uuid) -> Result<bool> {
    Ok(DecisionRepo::new(conn).list_open_for_node(node)?.iter().any(|d| d.protocol.as_deref() == Some(PROTOCOL)))
}

/// File the request, unless one is already open on the node.
pub fn file_request(conn: &Connection, node: Uuid, growth: &Growth) -> Result<()> {
    if is_open(conn, node)? {
        return Ok(());
    }
    DecisionRepo::new(conn).create(node, None, Some(PROTOCOL), &new_decision(growth))?;
    Ok(())
}

/// The latest answer to a request of this kind on the node (ms), by anyone.
pub fn answered_at(conn: &Connection, node: Uuid) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MAX(a.answered_at) FROM decision_answers a JOIN decisions d ON d.id = a.decision_id
         WHERE d.node_id = ?1 AND d.protocol = ?2",
        params![uuid_to_blob(node), PROTOCOL],
        |row| row.get(0),
    )?)
}

/// What the first answer to one of these requests does: [`NARROW`] (option 1)
/// writes [`SCOPE_CONSTRAINT`] on the node in the user's name, once.
/// `asked_in` is the state the node is in, which sets the phase the
/// constraint is introduced in.
pub(crate) fn on_answer(conn: &Connection, node: Uuid, option: Option<i64>) -> Result<()> {
    if option != Some(1) {
        return Ok(());
    }
    let repo = ObligationRepo::new(conn);
    let existing = repo.list_for_node(node)?;
    if existing.iter().any(|o| o.body == SCOPE_CONSTRAINT) {
        return Ok(());
    }
    let state: Option<String> = crate::outline::repos::NodeRepo::new(conn).get_lifecycle(node)?;
    let phase = if state.as_deref() == Some("proposed") { "requirements" } else { "design" };
    let ordinal = existing.iter().filter(|o| o.kind == KIND_CONSTRAINT).map(|o| o.ordinal).max().unwrap_or(-1) + 1;
    repo.insert(&NodeObligation {
        id: Uuid::now_v7(),
        node_id: node,
        kind: KIND_CONSTRAINT.to_string(),
        ordinal,
        section: None,
        body: SCOPE_CONSTRAINT.to_string(),
        phase: phase.to_string(),
        acts_in: ACTS_IN_DESIGN.to_string(),
        visual_design_path: None,
        code_only: None,
        authority: AUTHORITY_USER.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::outline::repos::NodeRepo;

    fn setup(state: &str) -> (Connection, Uuid) {
        let dir = tod_test_util::scratch_dir(format!("tod-scope-growth-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "n", "N").unwrap();
        NodeRepo::new(&conn).set_lifecycle(node, state).unwrap();
        (conn, node)
    }

    fn growth() -> Growth {
        Growth { phase: "design".into(), rounds: 2, from_chars: 30_000, to_chars: 74_000, fixes: vec!["add an OIDC role".into()] }
    }

    fn open(conn: &Connection, node: Uuid) -> Vec<crate::decisions::Decision> {
        DecisionRepo::new(conn).list_open_for_node(node).unwrap()
    }

    #[test]
    fn one_request_is_open_at_a_time_and_says_what_grew() {
        let (conn, node) = setup("design");
        file_request(&conn, node, &growth()).unwrap();
        file_request(&conn, node, &growth()).unwrap();
        let open = open(&conn, node);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].protocol.as_deref(), Some(PROTOCOL));
        assert_eq!(open[0].options, vec![NARROW.to_string(), KEEP.to_string()]);
        assert!(open[0].question.contains("from 30000 to 74000"), "{}", open[0].question);
        assert!(open[0].question.contains("add an OIDC role"));
        assert_eq!(open[0].status, "pending", "the app's own request is never triaged");
    }

    #[test]
    fn narrowing_writes_the_users_scope_constraint_once_and_keeping_writes_nothing() {
        let (conn, node) = setup("design");
        file_request(&conn, node, &growth()).unwrap();
        let id = open(&conn, node)[0].id;
        assert_eq!(answered_at(&conn, node).unwrap(), None);
        DecisionRepo::new(&conn).answer(id, Some(1), None, "user").unwrap();
        assert!(answered_at(&conn, node).unwrap().is_some());
        let scope: Vec<_> = ObligationRepo::new(&conn)
            .list_for_node(node)
            .unwrap()
            .into_iter()
            .filter(|o| o.body == SCOPE_CONSTRAINT)
            .collect();
        assert_eq!(scope.len(), 1);
        assert_eq!((scope[0].authority.as_str(), scope[0].kind.as_str(), scope[0].phase.as_str()), ("user", "constraint", "design"));

        // A second request narrowed again adds no second copy.
        file_request(&conn, node, &growth()).unwrap();
        let again = open(&conn, node)[0].id;
        DecisionRepo::new(&conn).answer(again, Some(1), None, "user").unwrap();
        let count = ObligationRepo::new(&conn).list_for_node(node).unwrap().iter().filter(|o| o.body == SCOPE_CONSTRAINT).count();
        assert_eq!(count, 1);

        let (conn, node) = setup("planning");
        file_request(&conn, node, &growth()).unwrap();
        let id = open(&conn, node)[0].id;
        DecisionRepo::new(&conn).answer(id, Some(2), None, "user").unwrap();
        assert!(ObligationRepo::new(&conn).list_for_node(node).unwrap().is_empty());
    }
}
