//! The shared context catalog may travel with a node's opening. Keep the
//! receiver's first sample and confine new versions to owned user turns.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use uuid::Uuid;

use super::{Change, SqlValue, to_sql};
use crate::context_versions::{self, CATALOG_TABLES};

#[derive(Default)]
pub(super) struct Incoming {
    changes: HashMap<usize, String>,
    known: HashMap<String, bool>,
}

impl Incoming {
    pub(super) fn read(conn: &Connection, changes: &[Change]) -> Result<Self> {
        let mut incoming = Self::default();
        for (index, change) in changes.iter().enumerate() {
            if !CATALOG_TABLES.contains(&change.table.as_str()) {
                continue;
            }
            let version_row = change.table == "context_versions";
            let key_name = if version_row {
                "hash"
            } else {
                "context_version"
            };
            ensure!(
                if version_row {
                    change.key.len() == 1
                } else {
                    change.key.len() == 2
                        && matches!(change.key.get("ordinal"), Some(SqlValue::Integer(index)) if *index >= 0)
                },
                "invalid context catalog row key in {}",
                change.table,
            );
            let Some(SqlValue::Text(version)) = change.key.get(key_name) else {
                anyhow::bail!("missing context version key in {}", change.table);
            };
            let after = change
                .after
                .as_ref()
                .context("a node cannot delete a context catalog entry")?;
            ensure!(
                change.before.is_none()
                    && change
                        .key
                        .iter()
                        .all(|(key, value)| after.get(key) == Some(value)),
                "a node can only append a context catalog entry under its own key",
            );
            if !incoming.known.contains_key(version) {
                let exists = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM context_versions WHERE hash = ?1)",
                    [version],
                    |row| row.get(0),
                )?;
                incoming.known.insert(version.clone(), exists);
            }
            incoming.changes.insert(index, version.clone());
        }
        Ok(incoming)
    }

    pub(super) fn contains(&self, index: usize) -> bool {
        self.changes.contains_key(&index)
    }

    pub(super) fn is_known(&self, index: usize) -> bool {
        self.changes
            .get(&index)
            .is_some_and(|version| self.known[version])
    }

    pub(super) fn validate(
        &self,
        conn: &Connection,
        changes: &[Change],
        upserts: &[(usize, Option<Uuid>)],
        allowed: &HashSet<Uuid>,
    ) -> Result<()> {
        if self.known.is_empty() {
            return Ok(());
        }
        let mut referenced = HashSet::new();
        for (index, owner) in upserts {
            let change = &changes[*index];
            if change.table != "conversation_turns"
                || !owner.is_some_and(|owner| allowed.contains(&owner))
            {
                continue;
            }
            let after = change.after.as_ref().expect("upsert has a row");
            if let (Some(SqlValue::Text(version)), Some(conversation), Some(seq)) = (
                after.get("context_version"), after.get("conversation_id"), after.get("seq"),
            ) && self.known.contains_key(version)
                && conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_turns
                     WHERE conversation_id = ?1 AND seq = ?2 AND context_version = ?3 AND role = 'user')",
                    params![to_sql(conversation)?, to_sql(seq)?, version],
                    |row| row.get::<_, bool>(0),
                )?
            {
                referenced.insert(version.as_str());
            }
        }
        for (version, known) in &self.known {
            ensure!(
                referenced.contains(version.as_str()),
                "unreferenced context catalog entry {version} in node sync",
            );
            if !known {
                context_versions::verify_catalog_entry(conn, version)?;
            }
        }
        Ok(())
    }
}
