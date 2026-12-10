//! Idempotent writer for mechanical checks on a recorded session.

use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::lessons::{self, Attribution, NewLesson};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub key: String,
    pub rule: String,
    pub summary: String,
    pub urgent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Findings {
    pub node: Uuid,
    pub conversation: Uuid,
    pub shepherd: bool,
    pub target: String,
    pub platform: Option<String>,
    pub findings: Vec<Finding>,
}

pub(crate) fn record(conn: &Connection, input: &Findings) -> Result<Vec<Uuid>> {
    let mut written = Vec::new();
    let source = if input.shepherd {
        lessons::SOURCE_SHEPHERD
    } else {
        lessons::SOURCE_EFFICIENCY
    };
    for finding in &input.findings {
        let key = format!(
            "egregious:{}:{}:{}",
            input.conversation, finding.rule, finding.key
        );
        let lesson = lessons::record_once(
            conn,
            &NewLesson {
                node_id: input.node,
                conversation_id: Some(input.conversation),
                source: source.into(),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                target: input.target.clone(),
                summary: finding.summary.clone(),
                attribution: Attribution {
                    cause: Some(finding.rule.clone()),
                    platform: input.platform.clone(),
                    urgent: finding.urgent,
                    ..Default::default()
                },
                ..Default::default()
            },
            &key,
        )?;
        if let Some(lesson) = lesson {
            written.push(lesson.id);
        }
    }
    Ok(written)
}
