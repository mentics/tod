//! What a tag's change means for the tasks that carry it
//! (`doc/redesign/tags-and-relationships.md`, "tag changes reach tagged items
//! at once").
//!
//! An item reads its tags live, so a change reaches it the moment it is made.
//! What is left is whether a task already past `planning` needs to act on it.
//! tod detects the change itself: the lifecycle baseline
//! ([`crate::lifecycle_baseline`]) holds the tags as the task last checked
//! them, and [`pending`] is the difference to the tags now. One small model
//! session per task and change (`tod_core::conversation::tag_change`) answers
//! with one verb of `tod-cli tagcheck`:
//!
//! - **no action**: the change does not touch what the task did;
//! - **re-verify** some obligations: their verdicts are reopened, as a
//!   send-back to `verifying` does ([`crate::send_back`]);
//! - **send back** to a named phase with a reason.
//!
//! Every answer is recorded in the task's Activity ([`KIND_TAG_CHECK`]) and
//! brings the baseline's tags up to date, so the same change is never checked
//! twice; a check that failed is recorded too and leaves the baseline alone,
//! so it is tried again.

use crate::conversation::{ConversationRepo, ProtocolKind};
use crate::lifecycle_baseline::{BaselineRepo, BaselineTag, tags_now};
use crate::node_timeline::{KIND_TAG_CHECK, TimelineEntry, TimelineRepo};
use crate::outline::repos::NodeRepo;
use crate::send_back;
use anyhow::{Result, bail};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

pub const NO_ACTION: &str = "no_action";
pub const REVERIFY: &str = "reverify";
pub const SEND_BACK: &str = "send_back";
/// Recorded when the session could not answer (an error, never hidden).
pub const FAILED: &str = "failed";
/// What a send-back the loop guard refused is recorded as.
pub const STOPPED: &str = "stopped";

/// What the check answered, as the Activity entry's detail holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    /// What changed in the task's tags, one line each.
    pub changes: Vec<String>,
    /// [`NO_ACTION`], [`REVERIFY`], [`SEND_BACK`], [`STOPPED`] or [`FAILED`].
    pub answer: String,
    /// The session's reason, or for [`FAILED`] the error.
    pub reason: String,
    /// The obligations to re-verify (short ids), for [`REVERIFY`].
    #[serde(default)]
    pub obligations: Vec<String>,
    /// The phase the task was sent back to, for [`SEND_BACK`] and [`REVERIFY`].
    #[serde(default)]
    pub to: Option<String>,
}

impl Checked {
    /// The answer in a few words, for an inspector.
    pub fn headline(&self) -> String {
        match (self.answer.as_str(), self.to.as_deref()) {
            (NO_ACTION, _) => "No action needed".to_string(),
            (REVERIFY, _) => format!("Re-verify {} obligation(s)", self.obligations.len()),
            (SEND_BACK, Some(to)) => format!("Sent back to {to}"),
            (SEND_BACK, None) => "Sent back".to_string(),
            (STOPPED, _) => "Sending it back was stopped for you".to_string(),
            (FAILED, _) => "The check failed; tod tries again".to_string(),
            (other, _) => other.to_string(),
        }
    }

    /// The answer as the Activity shows it: the reason, then what changed.
    pub fn text(&self) -> String {
        let mut out = self.reason.trim().to_string();
        if !self.obligations.is_empty() {
            out.push_str(&format!("\n\nObligations to verify again: {}", self.obligations.join(", ")));
        }
        if !self.changes.is_empty() {
            out.push_str("\n\nWhat changed:");
            for change in &self.changes {
                out.push_str(&format!("\n- {change}"));
            }
        }
        out
    }
}

impl TimelineEntry {
    /// The answer an Activity entry of [`KIND_TAG_CHECK`] holds.
    pub fn tag_check(&self) -> Option<Checked> {
        if self.kind != KIND_TAG_CHECK {
            return None;
        }
        serde_json::from_str(&self.detail).ok()
    }
}

/// Each way `now` differs from `before`, one line each: a tag removed or
/// added, its description changed, an obligation it carries added, removed or
/// reworded.
pub fn changes(before: &[BaselineTag], now: &[BaselineTag]) -> Vec<String> {
    let find = |list: &[BaselineTag], name: &str| list.iter().find(|t| t.name.eq_ignore_ascii_case(name)).cloned();
    let label = |id: &str| match Uuid::parse_str(id) {
        Ok(uuid) => crate::interview::short_id(uuid),
        Err(_) => id.to_string(),
    };
    let mut out = Vec::new();
    for was in before {
        let Some(is) = find(now, &was.name) else {
            out.push(format!("Tag {} was removed", was.name));
            continue;
        };
        if is.description.trim() != was.description.trim() {
            out.push(format!(
                "Tag {}'s description changed from \"{}\" to \"{}\"",
                is.name,
                was.description.trim(),
                is.description.trim()
            ));
        }
        for (id, text) in &was.obligations {
            match is.obligations.iter().find(|(held, _)| held == id) {
                None => out.push(format!("Tag {} no longer carries [{}] {}", is.name, label(id), text).trim_end().to_string()),
                Some((_, now_text)) if now_text != text => {
                    out.push(format!("Tag {}'s [{}] was reworded from \"{}\" to \"{}\"", is.name, label(id), text, now_text))
                }
                Some(_) => {}
            }
        }
        for (id, text) in &is.obligations {
            if !was.obligations.iter().any(|(held, _)| held == id) {
                out.push(format!("Tag {} now carries [{}] {}", is.name, label(id), text).trim_end().to_string());
            }
        }
    }
    for is in now {
        if find(before, &is.name).is_none() {
            out.push(format!("Tag {} was added", is.name));
        }
    }
    out
}

/// What changed in `node`'s tags since it last checked them. Empty when
/// nothing did, and for a node with no baseline (not yet `ready`) or one
/// taken before tags carried obligations: those are not judged on their tags.
pub fn pending(conn: &Connection, node: Uuid) -> Result<Vec<String>> {
    let Some(baseline) = BaselineRepo::new(conn).get(node)? else {
        return Ok(Vec::new());
    };
    let Some(before) = baseline.tags else {
        return Ok(Vec::new());
    };
    Ok(changes(&before, &tags_now(conn, node)?))
}

/// The node's latest recorded check, with when it was made.
pub fn latest(conn: &Connection, node: Uuid) -> Result<Option<(i64, Checked)>> {
    Ok(TimelineRepo::new(conn)
        .list(node)?
        .into_iter()
        .rev()
        .find_map(|e| e.tag_check().map(|checked| (e.at, checked))))
}

/// A write of the tag check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    /// The check session's answer (`tod-cli tagcheck answer`).
    Answer {
        conversation: Uuid,
        answer: String,
        /// The phase, for [`SEND_BACK`].
        #[serde(default)]
        to: Option<String>,
        reason: String,
        /// The obligations, for [`REVERIFY`].
        #[serde(default)]
        obligations: Vec<Uuid>,
    },
    /// The check could not be made: recorded in the Activity as failed.
    Failed { node: Uuid, error: String },
}

/// Apply `op` as `actor`.
pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    match op {
        Op::Failed { node, error } => {
            let state = NodeRepo::new(conn).get_lifecycle(*node)?.unwrap_or_default();
            let checked = Checked {
                changes: pending(conn, *node)?,
                answer: FAILED.to_string(),
                reason: error.clone(),
                obligations: Vec::new(),
                to: None,
            };
            TimelineRepo::new(conn).record(&TimelineEntry::new(
                *node,
                KIND_TAG_CHECK,
                &state,
                "Tag check failed; tod tries again",
                true,
                serde_json::to_string(&checked)?,
            ))?;
            Ok(json!({}))
        }
        Op::Answer { conversation, answer, to, reason, obligations } => {
            let Some(row) = ConversationRepo::new(conn).get(*conversation)? else {
                bail!("conversation {conversation} not found");
            };
            if row.protocol != ProtocolKind::TagChange {
                bail!("only the tag check's own session answers it (`tod-cli tagcheck answer`)");
            }
            let named = crate::conversation::actor_conversation(actor).or_else(|| crate::conversation::agent_actor_conversation(actor));
            if named.is_some_and(|id| id != row.id) {
                bail!("conversation {} is not the one writing ({actor})", row.id);
            }
            let Some(node) = row.focus.node_id() else {
                bail!("conversation {} is not about a node", row.id);
            };
            let reason = reason.trim();
            if reason.is_empty() {
                bail!("an answer needs a reason: what in the change does or does not touch this task");
            }
            let changes = pending(conn, node)?;
            let state = NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default();
            let mut checked = Checked {
                changes,
                answer: answer.clone(),
                reason: reason.to_string(),
                obligations: obligations.iter().map(|id| crate::interview::short_id(*id)).collect(),
                to: None,
            };
            let title = match answer.as_str() {
                NO_ACTION => "Tag check: no action".to_string(),
                REVERIFY | SEND_BACK => {
                    let target = if answer == REVERIFY {
                        if obligations.is_empty() {
                            bail!("re-verify names the obligations whose verdicts reopen (--obligation)");
                        }
                        "verifying".to_string()
                    } else {
                        match to.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                            Some(to) => to.to_string(),
                            None => bail!("send-back names the phase to send the task to (--to)"),
                        }
                    };
                    let result = send_back::execute(
                        conn,
                        actor,
                        &send_back::Request {
                            conversation_id: row.id,
                            to: target.clone(),
                            reason: reason.to_string(),
                            evidence: Vec::new(),
                            obligations: if answer == REVERIFY { obligations.clone() } else { Vec::new() },
                        },
                    )?;
                    if result["outcome"] == send_back::OUTCOME_STOPPED {
                        checked.answer = STOPPED.to_string();
                        checked.reason = format!("{} ({reason})", result["why"].as_str().unwrap_or("the loop guard refused it"));
                        "Tag check: sending the task back was stopped for you".to_string()
                    } else {
                        checked.to = Some(target.clone());
                        if answer == REVERIFY {
                            format!("Tag check: re-verify {} obligation(s)", obligations.len())
                        } else {
                            format!("Tag check: sent back to {target}")
                        }
                    }
                }
                other => bail!("`{other}` is not an answer: use no_action, reverify or send_back"),
            };
            let failed = checked.answer == STOPPED;
            TimelineRepo::new(conn).record(&TimelineEntry::new(node, KIND_TAG_CHECK, &state, title, failed, serde_json::to_string(&checked)?))?;
            BaselineRepo::new(conn).record_tags(node)?;
            Ok(json!({ "outcome": checked.answer, "to": checked.to }))
        }
    }
}

/// Whether the check is owed for `node`: past `planning` (it has a baseline),
/// not `done`, and its tags differ from what it last checked.
pub fn owed(conn: &Connection, node: Uuid) -> Result<Option<Vec<String>>> {
    let Some(state) = NodeRepo::new(conn).get_lifecycle(node)? else {
        return Ok(None);
    };
    if state == "done" {
        return Ok(None);
    }
    let changes = pending(conn, node)?;
    Ok((!changes.is_empty()).then_some(changes))
}

/// Every node owed the check, with what changed.
pub fn all_owed(conn: &Connection) -> Result<Vec<(Uuid, Vec<String>)>> {
    let mut stmt = conn.prepare("SELECT node_id FROM lifecycle_baselines")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, Vec<u8>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for blob in ids {
        let node = crate::outline::uuid_blob::blob_to_uuid_sql(&blob)?;
        if let Some(changes) = owed(conn, node)? {
            out.push((node, changes));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::interview::{ACTOR_USER, InterviewCommand};
    use crate::relationships::Op as RelOp;
    use std::path::Path;

    fn tag(name: &str, description: &str, obligations: &[(&str, &str)]) -> BaselineTag {
        BaselineTag {
            name: name.into(),
            description: description.into(),
            obligations: obligations.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        }
    }

    #[test]
    fn the_difference_names_each_thing_that_changed() {
        let before = vec![tag("pay", "Money", &[("a", "Use cents"), ("b", "Log it")]), tag("old", "", &[])];
        let now = vec![tag("pay", "Money and tax", &[("a", "Use integer cents"), ("c", "Round half up")]), tag("new", "", &[])];
        let found = changes(&before, &now);
        assert_eq!(
            found,
            vec![
                "Tag pay's description changed from \"Money\" to \"Money and tax\"".to_string(),
                "Tag pay's [a] was reworded from \"Use cents\" to \"Use integer cents\"".to_string(),
                "Tag pay no longer carries [b] Log it".to_string(),
                "Tag pay now carries [c] Round half up".to_string(),
                "Tag old was removed".to_string(),
                "Tag new was added".to_string(),
            ]
        );
        assert!(changes(&before, &before).is_empty());
    }

    struct Fx {
        conn: Connection,
        node: Uuid,
    }

    fn setup(state: &str) -> Fx {
        let dir = tod_test_util::scratch_dir(format!("tod-tag-checks-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(node, "n", "N").unwrap();
        nodes.set_tags(node, &["pay".to_string()]).unwrap();
        crate::relationships::run_op(&conn, ACTOR_USER, &RelOp::DescribeTag { tag: "pay".into(), description: "Money".into(), at: 1 }).unwrap();
        // Entering `ready` takes the baseline; a node set straight to a later state has none.
        let rank = |s: &str| crate::settings::VALID_LIFECYCLE_STATES.iter().position(|v| *v == s).unwrap();
        if rank(state) >= rank("ready") {
            nodes.set_lifecycle(node, "ready").unwrap();
        }
        nodes.set_lifecycle(node, state).unwrap();
        Fx { conn, node }
    }

    fn describe(fx: &Fx, description: &str) {
        crate::relationships::run_op(&fx.conn, ACTOR_USER, &RelOp::DescribeTag { tag: "pay".into(), description: description.into(), at: 2 }).unwrap();
    }

    fn session(fx: &Fx) -> Uuid {
        crate::conversation::ConversationRepo::new(&fx.conn)
            .create(crate::conversation::Focus::Node(fx.node), ProtocolKind::TagChange, None, None, None)
            .unwrap()
            .id
    }

    fn answer(fx: &Fx, conversation: Uuid, answer: &str, to: Option<&str>, obligations: Vec<Uuid>) -> Result<serde_json::Value> {
        crate::interview::execute(
            &fx.conn,
            Path::new("."),
            &crate::conversation::agent_actor_for(conversation),
            &InterviewCommand::TagCheck(Op::Answer {
                conversation,
                answer: answer.into(),
                to: to.map(str::to_string),
                reason: "because".into(),
                obligations,
            }),
        )
    }

    #[test]
    fn a_task_is_owed_a_check_only_past_planning_and_until_it_has_one() {
        let early = setup("design");
        describe(&early, "Money and tax");
        assert!(owed(&early.conn, early.node).unwrap().is_none(), "before ready there is no baseline to judge by");

        let fx = setup("active");
        assert!(owed(&fx.conn, fx.node).unwrap().is_none());
        describe(&fx, "Money and tax");
        let changes = owed(&fx.conn, fx.node).unwrap().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(all_owed(&fx.conn).unwrap().len(), 1, "only the task past planning");

        let conversation = session(&fx);
        let out = answer(&fx, conversation, NO_ACTION, None, vec![]).unwrap();
        assert_eq!(out["outcome"], NO_ACTION);
        assert!(owed(&fx.conn, fx.node).unwrap().is_none(), "the answer brings the recorded tags up to date");
        let (_, checked) = latest(&fx.conn, fx.node).unwrap().unwrap();
        assert_eq!(checked.answer, NO_ACTION);
        assert_eq!(checked.changes, changes);

        NodeRepo::new(&fx.conn).set_lifecycle(fx.node, "done").unwrap();
        describe(&fx, "Money, tax and fees");
        assert!(owed(&fx.conn, fx.node).unwrap().is_none(), "a done task is not checked");
    }

    #[test]
    fn a_send_back_answer_moves_the_task_and_is_recorded() {
        let fx = setup("active");
        describe(&fx, "Money and tax");
        let conversation = session(&fx);
        let out = answer(&fx, conversation, SEND_BACK, Some("design"), vec![]).unwrap();
        assert_eq!(out["outcome"], SEND_BACK);
        assert_eq!(NodeRepo::new(&fx.conn).get_lifecycle(fx.node).unwrap().as_deref(), Some("design"));
        let (_, checked) = latest(&fx.conn, fx.node).unwrap().unwrap();
        assert_eq!(checked.to.as_deref(), Some("design"));
        let entries = TimelineRepo::new(&fx.conn).list(fx.node).unwrap();
        assert!(entries.iter().any(|e| e.kind == crate::node_timeline::KIND_SEND_BACK), "the send-back path recorded its own entry");
    }

    #[test]
    fn a_bad_answer_is_an_error_and_changes_nothing() {
        let fx = setup("active");
        describe(&fx, "Money and tax");
        let conversation = session(&fx);
        assert!(answer(&fx, conversation, REVERIFY, None, vec![]).unwrap_err().to_string().contains("--obligation"));
        assert!(answer(&fx, conversation, SEND_BACK, None, vec![]).unwrap_err().to_string().contains("--to"));
        assert!(answer(&fx, conversation, "shrug", None, vec![]).unwrap_err().to_string().contains("not an answer"));
        // Not later than where the task is.
        assert!(answer(&fx, conversation, SEND_BACK, Some("verifying"), vec![]).is_err());
        assert_eq!(NodeRepo::new(&fx.conn).get_lifecycle(fx.node).unwrap().as_deref(), Some("active"));
        assert!(owed(&fx.conn, fx.node).unwrap().is_some(), "nothing was answered");
        // Another kind of session may not answer.
        let other = crate::conversation::ConversationRepo::new(&fx.conn)
            .create(crate::conversation::Focus::Node(fx.node), ProtocolKind::Implementation, None, None, None)
            .unwrap()
            .id;
        assert!(answer(&fx, other, NO_ACTION, None, vec![]).unwrap_err().to_string().contains("only the tag check"));
    }

    #[test]
    fn a_reverify_answer_reopens_only_the_named_verdicts() {
        use crate::verification::{VerdictHow, VerdictRepo};
        let fx = setup("review");
        let obligation = |index: usize, body: &str| {
            let id = Uuid::new_v4();
            crate::outline::repos::ObligationRepo::new(&fx.conn).insert_at(id, fx.node, "requirement", index, None, body, "design").unwrap();
            id
        };
        let (named, other) = (obligation(0, "Amounts in cents"), obligation(1, "Logs"));
        let verdicts = VerdictRepo::new(&fx.conn);
        verdicts.record(fx.node, named, None, "verified", "ran it", &VerdictHow::method("live")).unwrap();
        verdicts.record(fx.node, other, None, "verified", "ran it", &VerdictHow::method("live")).unwrap();
        describe(&fx, "Money and tax");
        let conversation = session(&fx);
        let out = answer(&fx, conversation, REVERIFY, None, vec![named]).unwrap();
        assert_eq!(out["outcome"], REVERIFY);
        assert_eq!(NodeRepo::new(&fx.conn).get_lifecycle(fx.node).unwrap().as_deref(), Some("verifying"));
        let latest = verdicts.latest_for_node(fx.node).unwrap();
        assert!(!latest[&named].is_verified());
        assert!(latest[&other].is_verified());
        let (_, checked) = latest_check(&fx);
        assert_eq!((checked.answer.as_str(), checked.to.as_deref()), (REVERIFY, Some("verifying")));
        assert!(owed(&fx.conn, fx.node).unwrap().is_none());
    }

    fn latest_check(fx: &Fx) -> (i64, Checked) {
        latest(&fx.conn, fx.node).unwrap().unwrap()
    }

    #[test]
    fn a_failed_check_is_recorded_and_leaves_the_change_owed() {
        let fx = setup("active");
        describe(&fx, "Money and tax");
        crate::interview::execute(
            &fx.conn,
            Path::new("."),
            ACTOR_USER,
            &InterviewCommand::TagCheck(Op::Failed { node: fx.node, error: "no provider".into() }),
        )
        .unwrap();
        let (_, checked) = latest(&fx.conn, fx.node).unwrap().unwrap();
        assert_eq!(checked.answer, FAILED);
        assert_eq!(checked.reason, "no provider");
        assert!(owed(&fx.conn, fx.node).unwrap().is_some());
    }
}
