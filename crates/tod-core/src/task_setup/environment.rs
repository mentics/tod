//! Editing the variables and secrets defined on one task
//! (`tod_store::environment`). A secret's value only ever goes in: nothing
//! here returns one.

use super::settle;
use std::path::Path;
use tod_store::credentials::CredentialStore;
use tod_store::environment::{self, Auth, Entry, EntryKind};
use tod_store::environment_presets::{TestOutcome, test_call};
use tod_store::fleet::FleetStore;
use tod_store::outline::{DisplayTitle, OutlineMutation};
use uuid::Uuid;

/// One entry in a task's environment, its value left out when it is a secret.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub entry: Entry,
    /// The title of the ancestor that defines it; `None` when this task does.
    pub from: Option<String>,
    /// A secret has a stored value.
    pub is_set: bool,
}

impl Row {
    /// "$TOKEN · secret · set · api.example.com (Bearer token)".
    pub fn detail(&self) -> String {
        let e = &self.entry;
        let mut out = format!("${}", e.env_name());
        if e.kind == EntryKind::Secret {
            out.push_str(if self.is_set { " · secret · set" } else { " · secret · not set" });
            if !e.hosts.is_empty() {
                out.push_str(&format!(" · {} ({})", e.hosts.join(", "), e.auth.label()));
            }
        } else {
            out.push_str(&format!(" · variable · {}", e.value.as_deref().unwrap_or("")));
        }
        if let Some(from) = &self.from {
            out.push_str(&format!(" · from {from}"));
        }
        out
    }
}

/// Everything an agent on `node` gets, nearest definition winning. Reads the
/// keychain.
pub fn rows(fleet: &FleetStore, root: &Path, node: Uuid) -> Result<Vec<Row>, String> {
    let store = CredentialStore::from_data_root(root);
    fleet
        .read(|conn| {
            environment::resolve(conn, node)?
                .into_iter()
                .map(|r| {
                    let from = if r.inherited {
                        let source = tod_store::outline::repos::NodeRepo::new(conn).get(r.source_node)?;
                        Some(source.map_or_else(|| "an ancestor".to_string(), |n| n.display_title()))
                    } else {
                        None
                    };
                    Ok(Row { from, is_set: r.is_set(&store), entry: r.entry })
                })
                .collect()
        })
        .map_err(|e| format!("Could not read the environment: {e:#}"))
}

/// The hosts in a free-text field: names or URLs, split by commas or spaces.
pub fn hosts(text: &str) -> Vec<String> {
    text.split([',', ' ', '\n']).filter_map(environment::host_of).collect()
}

/// How a secret is sent, from a form's style key and its one or two fields.
pub fn auth(style: &str, extra: &str, template: &str) -> Auth {
    let extra = extra.trim().to_string();
    match style {
        "header" => Auth::Header { header: extra },
        "basic" => Auth::Basic { username: extra },
        "custom" => Auth::Custom { header: extra, template: template.into() },
        _ => Auth::Bearer,
    }
}

/// The inverse of [`auth`]: style key, extra field, template.
pub fn auth_fields(auth: &Auth) -> (&'static str, String, String) {
    match auth {
        Auth::Bearer => ("bearer", String::new(), String::new()),
        Auth::Header { header } => ("header", header.clone(), String::new()),
        Auth::Basic { username } => ("basic", username.clone(), String::new()),
        Auth::Custom { header, template } => ("custom", header.clone(), template.clone()),
    }
}

fn own(fleet: &FleetStore, node: Uuid) -> Result<Vec<Entry>, String> {
    fleet.read(|conn| environment::entries(conn, node)).map_err(|e| format!("Could not read the environment: {e:#}"))
}

fn write(fleet: &FleetStore, node: Uuid, entries: Vec<Entry>) -> Result<(), String> {
    const WHAT: &str = "Could not save the environment";
    fleet
        .enqueue_outline(OutlineMutation::SetNodeEnvironment { node_id: node, entries })
        .map_err(|e| format!("{WHAT}: {e}"))?;
    settle(fleet, WHAT)
}

/// Save `entry` on `node`, replacing `original` when it edits one. `secret` is
/// the value typed for a secret; empty keeps the stored one, which follows a
/// rename.
pub fn save(
    fleet: &FleetStore,
    root: &Path,
    node: Uuid,
    original: Option<&str>,
    entry: Entry,
    secret: &str,
) -> Result<(), String> {
    entry.validate().map_err(|e| e.to_string())?;
    let mut list = own(fleet, node)?;
    list.retain(|e| Some(e.name.as_str()) != original);
    if list.iter().any(|e| e.name.eq_ignore_ascii_case(&entry.name)) {
        return Err(format!("{} is already defined on this node", entry.name));
    }
    let store = CredentialStore::from_data_root(root);
    let account = environment::secret_account(node, &entry.name);
    let renamed_from = original.filter(|old| *old != entry.name);
    if entry.kind == EntryKind::Secret {
        let value = if secret.trim().is_empty() {
            renamed_from.and_then(|old| store.get_named(&environment::secret_account(node, old)))
        } else {
            Some(secret.to_string())
        };
        if let Some(value) = value {
            store.set_named(&account, &value).map_err(|e| format!("Could not store the secret: {e}"))?;
        }
    }
    list.push(entry);
    write(fleet, node, list)?;
    // Only once the entry is saved, so a failure loses no value.
    if let Some(old) = renamed_from {
        environment::forget_secret(&store, node, old);
    }
    Ok(())
}

pub fn remove(fleet: &FleetStore, root: &Path, node: Uuid, name: &str) -> Result<(), String> {
    let mut list = own(fleet, node)?;
    list.retain(|e| e.name != name);
    write(fleet, node, list)?;
    environment::forget_secret(&CredentialStore::from_data_root(root), node, name);
    Ok(())
}

/// Call the entry's test URL with the typed value, or the stored one of the
/// entry it edits.
pub fn test(root: &Path, node: Uuid, original: Option<&str>, entry: &Entry, typed: &str) -> TestOutcome {
    if let Err(e) = entry.validate() {
        return TestOutcome { ok: false, message: e.to_string() };
    }
    let value = if typed.trim().is_empty() {
        CredentialStore::from_data_root(root)
            .get_named(&environment::secret_account(node, original.unwrap_or(&entry.name)))
    } else {
        Some(typed.to_string())
    };
    match value {
        Some(value) => test_call(entry, &value),
        None => TestOutcome { ok: false, message: "enter the secret value to test it".into() },
    }
}
