//! A draft's brief (`doc/redesign/supervision.md`, REQ-BLOCKERS-01): what
//! changed in a pull request ready for the user to mark ready, in words and as
//! a diagram of changed, affected and unchanged parts. The PR agent writes one
//! per head (`tod-cli pr brief`) once only a person is left; Resolve blockers
//! shows the latest, and says when the draft has moved past it.
//!
//! Schema v160. Synced and journaled like the node's other rows: a cloud
//! node's PR agent writes it in its sandbox.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::brief_diagram::Diagram;
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};

pub const TABLE: &str = "draft_briefs";

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS draft_briefs (
        id          BLOB PRIMARY KEY NOT NULL,
        node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        head        TEXT NOT NULL,
        summary     TEXT NOT NULL,
        diagram     TEXT,
        created_at  INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_draft_briefs_node ON draft_briefs(node_id, created_at);
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftBrief {
    pub id: Uuid,
    pub node_id: Uuid,
    /// The pull request's head it describes.
    pub head: String,
    /// What changed, in a few sentences.
    pub summary: String,
    pub diagram: Option<Diagram>,
    pub created_at: i64,
}

/// Record the brief for `head`, as `actor`: the PR agent's session about the
/// node, or the autopilot.
pub fn record(conn: &Connection, actor: &str, node: Uuid, head: &str, summary: &str, diagram: Option<&Diagram>) -> Result<DraftBrief> {
    let conversation = crate::conversation::actor_conversation(actor)
        .or_else(|| crate::conversation::agent_actor_conversation(actor));
    match conversation {
        Some(id) => {
            let found = crate::conversation::ConversationRepo::new(conn).get(id)?;
            let ok = found.is_some_and(|c| {
                c.protocol == crate::conversation::ProtocolKind::Pr && c.focus == crate::conversation::Focus::Node(node)
            });
            if !ok {
                bail!("only the pull request agent of this task writes its draft's brief");
            }
        }
        None if actor == "autopilot" => {}
        None => bail!("only the pull request agent writes a draft's brief"),
    }
    if head.trim().len() < 7 {
        bail!("--head must be the pull request's head commit (at least 7 characters)");
    }
    if summary.trim().is_empty() {
        bail!("say what changed (--summary)");
    }
    if let Some(diagram) = diagram {
        diagram.check()?;
    }
    let brief = DraftBrief {
        id: Uuid::new_v4(),
        node_id: node,
        head: head.trim().to_string(),
        summary: summary.trim().to_string(),
        diagram: diagram.cloned(),
        created_at: now_ms(),
    };
    conn.execute(
        "INSERT INTO draft_briefs (id, node_id, head, summary, diagram, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            uuid_to_blob(brief.id),
            uuid_to_blob(node),
            brief.head,
            brief.summary,
            brief.diagram.as_ref().map(serde_json::to_string).transpose()?,
            brief.created_at
        ],
    )?;
    Ok(brief)
}

/// The node's latest brief.
pub fn latest(conn: &Connection, node: Uuid) -> Result<Option<DraftBrief>> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'draft_briefs'",
        [],
        |row| row.get(0),
    )?;
    if !has {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT id, head, summary, diagram, created_at FROM draft_briefs WHERE node_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![uuid_to_blob(node)],
            |row| {
                Ok((
                    blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((id, head, summary, diagram, created_at)) = row else { return Ok(None) };
    let diagram = diagram
        .map(|json| serde_json::from_str(&json).map_err(|e| anyhow::anyhow!("draft brief {id}'s diagram cannot be read: {e}")))
        .transpose()?;
    Ok(Some(DraftBrief { id, node_id: node, head, summary, diagram, created_at }))
}

/// Whether `brief` describes `head` (one may be a short form of the other).
pub fn covers(brief: &DraftBrief, head: &str) -> bool {
    let (a, b) = (brief.head.as_str(), head.trim());
    !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind, actor_for};
    use crate::outline::repos::NodeRepo;

    #[test]
    fn only_the_pr_agent_writes_one_and_the_latest_covers_its_head() {
        let dir = tod_test_util::scratch_dir(format!("tod-draft-briefs-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = crate::fleet::schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "a", "A").unwrap();
        let repo = ConversationRepo::new(&conn);
        let pr = repo.create(Focus::Node(node), ProtocolKind::Pr, None, None, None).unwrap();
        let review = repo.create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap();
        assert!(record(&conn, &actor_for(review.id), node, "abcdef12", "x", None).is_err(), "a reviewer");
        assert!(record(&conn, "user", node, "abcdef12", "x", None).is_err(), "the user");
        assert!(record(&conn, &actor_for(pr.id), node, "abc", "x", None).is_err(), "a short head");
        assert!(latest(&conn, node).unwrap().is_none());
        let diagram = Diagram::parse(r#"{"parts":[{"id":"a","label":"API","state":"changed"},{"id":"b","label":"UI","state":"affected"}],"links":[{"from":"a","to":"b"}]}"#).unwrap();
        record(&conn, &actor_for(pr.id), node, "abcdef1234", "Adds retries.", Some(&diagram)).unwrap();
        let brief = latest(&conn, node).unwrap().unwrap();
        assert_eq!(brief.summary, "Adds retries.");
        assert_eq!(brief.diagram, Some(diagram));
        assert!(covers(&brief, "abcdef1"), "a short form of its head");
        assert!(!covers(&brief, "0123456789"), "a later head");
    }
}
