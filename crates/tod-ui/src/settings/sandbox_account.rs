//! The cloud sandbox account: the Blaxel workspace and the default image, kept in
//! the data root's `sandboxes.toml` (`tod_store::fleet::sandbox`), not `tod.yml`.

use super::model::{Doc, Field, Item, Kind, ListSpec, Section, decode_rows, encode_rows, parse_int};
use tod_sandbox::config::{ClaudeTokenVia, SchedulerKind};
use std::path::Path;
use tod_store::fleet::codex_cloud_auth;
use tod_store::fleet::sandbox::{AuthMode, Machine, machine_settings, set_machine_settings, account_settings, command_redirects, set_account_settings, set_command_redirects, set_sign_in, sign_in_mode};

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Account {
    pub workspace: String,
    pub image: String,
    /// `COMMAND=PATH` entries joined by `; `, as the store keeps them.
    pub redirects: String,
    /// How this computer signs in to the workspace (`sandboxes.toml`'s `auth`).
    pub auth: AuthMode,
    /// The author of the commits a sandbox makes (`tod.db`'s `git_identity`,
    /// `tod_store::git_identity`): empty when this computer has none set.
    pub git_name: String,
    pub git_email: String,
    /// Where and how sandboxes run, and the orchestrator (`sandboxes.toml`).
    pub machine: Machine,
    /// Sandboxes use this computer's Codex sign-in.
    pub codex_sign_in: bool,
}

/// The stored identity, read off the UI thread.
fn stored_identity(store: &super::model::Store) -> Result<Option<tod_store::git_identity::GitIdentity>, String> {
    match store {
        Some(access) => access.run(|fleet, _| fleet.read(tod_store::git_identity::get).map_err(|e| format!("Could not read the commit author. {e:#}"))),
        None => Ok(None),
    }
}

impl Doc for Account {
    fn load(root: &Path, store: &super::model::Store) -> Result<Self, String> {
        let (workspace, image) = account_settings(root);
        let identity = stored_identity(store)?;
        Ok(Account {
            workspace,
            image,
            redirects: command_redirects(root),
            auth: sign_in_mode(root),
            git_name: identity.as_ref().map(|i| i.name.clone()).unwrap_or_default(),
            git_email: identity.map(|i| i.email).unwrap_or_default(),
            machine: machine_settings(root),
            codex_sign_in: codex_cloud_auth::enabled(root),
        })
    }

    fn check(&self) -> Result<(), String> {
        let email = self.git_email.trim();
        if !email.is_empty() && !email.contains('@') {
            return Err(format!("{email:?} is not an email address."));
        }
        Ok(())
    }

    fn save(&self, root: &Path, store: &super::model::Store) -> Result<(), String> {
        self.save_identity(store)?;
        set_account_settings(root, &self.workspace, &self.image).map_err(|error| format!("{error:#}"))?;
        // Changing how to sign in forgets the cached sign-in, so only a real change writes it.
        if self.auth != sign_in_mode(root) {
            set_sign_in(root, self.auth, None).map_err(|error| format!("{error:#}"))?;
        }
        if self.machine != machine_settings(root) {
            set_machine_settings(root, &self.machine).map_err(|error| format!("{error:#}"))?;
        }
        set_command_redirects(root, &self.redirects).map_err(|error| format!("{error:#}"))?;
        if self.codex_sign_in != codex_cloud_auth::enabled(root) {
            codex_cloud_auth::set_enabled(root, self.codex_sign_in).map_err(|error| format!("{error:#}"))?;
            let Some(access) = store else { return Ok(()) };
            access.run(|fleet, _| {
                let sent = || {
                    if !self.codex_sign_in {
                        tod_store::fleet::provision::clear_cloud_codex_cached_sign_in(fleet)?;
                    }
                    tod_store::fleet::provision::rotate_cloud_codex_credentials(fleet)
                };
                sent().map(|_| ()).map_err(|error| format!("Saved, but the existing sandboxes were not all updated. {error:#}"))
            })?;
        }
        Ok(())
    }

    fn files(root: &Path) -> Vec<std::path::PathBuf> {
        vec![root.join("sandboxes.toml")]
    }

    fn page() -> &'static str {
        "Cloud sandboxes"
    }
}

impl Account {
    /// Write the commit author when it changed. Both parts are needed: the
    /// stored one stays until both are given, and says so.
    fn save_identity(&self, store: &super::model::Store) -> Result<(), String> {
        let stored = stored_identity(store)?;
        let (name, email) = (self.git_name.trim(), self.git_email.trim());
        if name.is_empty() && email.is_empty() {
            return match stored {
                None => Ok(()),
                Some(_) => Err("Commits made in a sandbox need an author: give both a name and an email.".into()),
            };
        }
        let identity = tod_store::git_identity::GitIdentity::validated(name, email).map_err(|error| format!("{error:#} Give both a name and an email."))?;
        if stored.as_ref() == Some(&identity) {
            return Ok(());
        }
        let Some(access) = store else { return Err("tod has no store to keep the commit author in.".into()) };
        access.run(|fleet, _| {
            fleet
                .enqueue(tod_store::fleet::FleetMutation::SetGitIdentity { name: identity.name.clone(), email: identity.email.clone() })
                .map_err(|e| format!("{e:#}"))?;
            fleet.writer().flush().map_err(|e| format!("Could not save the commit author. {e:#}"))
        })
    }
}

static REDIRECT_FIELDS: &[Field] = &[
    Field { id: "command", label: "Command", placeholder: "db-query", choices: &[] },
    Field { id: "path", label: "Run instead", placeholder: "/usr/local/bin/db-query", choices: &[] },
];

static REDIRECTS: ListSpec = ListSpec {
    noun: "replaced command",
    fields: REDIRECT_FIELDS,
    ordered: false,
    summary: |v| format!("{} → {}", if v[0].is_empty() { "New command" } else { &v[0] }, v[1]),
    blank: || vec!["".into(), "".into()],
};

pub static SECTIONS: &[Section<Account>] = &[
    Section {
        title: "Workspace",
        note: "",
        advanced: false,
        items: &[Item {
            id: "blaxel_workspace",
            name: "Blaxel workspace",
            hint: "Your team shares one. Empty turns cloud sandboxes off.",
            kind: Kind::Text { placeholder: "Off" },
            needs: None,
            read: |a| a.workspace.clone(),
            write: |a, v| {
                a.workspace = v.trim().to_string();
                Ok(())
            },
        },
        Item {
            id: "blaxel_sign_in",
            name: "Sign in with",
            hint: "How this computer signs in to the workspace: your Blaxel CLI session, or an API key (below).",
            kind: Kind::Segmented(&[("bl", "Blaxel CLI"), ("api-key", "API key")]),
            needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
            read: |a| match a.auth {
                AuthMode::Bl => "bl",
                AuthMode::ApiKey => "api-key",
            }
            .to_string(),
            write: |a, v| {
                a.auth = match v {
                    "bl" => AuthMode::Bl,
                    "api-key" => AuthMode::ApiKey,
                    other => return Err(format!("{other:?} is not a way to sign in.")),
                };
                Ok(())
            },
        }],
    },
    Section {
        title: "New sandboxes",
        note: "",
        advanced: false,
        items: &[Item {
            id: "sandbox_image",
            name: "Default image",
            hint: "Used when a location names none. Empty means Blaxel’s base image.",
            kind: Kind::Text { placeholder: "tod’s image" },
            needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
            read: |a| a.image.clone(),
            write: |a, v| {
                a.image = v.trim().to_string();
                Ok(())
            },
        }],
    },
    Section {
        title: "Commit author",
        note: "What every commit made in a sandbox is authored as.",
        advanced: false,
        items: &[
        Item {
            id: "git_name",
            name: "Commit as",
            hint: "Author name on commits made in a sandbox. Needs the email too.",
            kind: Kind::Text { placeholder: "This computer’s Git name" },
            needs: None,
            read: |a| a.git_name.clone(),
            write: |a, v| {
                a.git_name = v.trim().to_string();
                Ok(())
            },
        },
        Item {
            id: "git_email",
            name: "Commit email",
            hint: "Author email on those commits. Sandboxes made from now on commit as this author.",
            kind: Kind::Text { placeholder: "This computer’s Git email" },
            needs: None,
            read: |a| a.git_email.clone(),
            write: |a, v| {
                a.git_email = v.trim().to_string();
                Ok(())
            },
        }],
    },
    Section {
        title: "Replaced commands",
        note: "An agent that runs the first is told to run the second. Only a sandbox made from a golden remade after this has them.",
        advanced: false,
        items: &[Item {
            id: "command_redirects",
            name: "Replaced commands",
            hint: "A command an agent is turned away from in a sandbox, and the one to run instead.",
            kind: Kind::List(&REDIRECTS),
            needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
            read: |a| {
                let rows: Vec<Vec<String>> = a
                    .redirects
                    .split([';', '\n'])
                    .map(str::trim)
                    .filter(|e| !e.is_empty())
                    .map(|e| match e.split_once('=') {
                        Some((c, p)) => vec![c.trim().to_string(), p.trim().to_string()],
                        None => vec![e.to_string(), String::new()],
                    })
                    .collect();
                encode_rows(&rows)
            },
            write: |a, v| {
                let mut specs = Vec::new();
                for (index, row) in decode_rows(v)?.into_iter().enumerate() {
                    let spec = format!("{}={}", row[0].trim(), row[1].trim());
                    tod_sandbox::config::CommandRedirect::parse(&spec).map_err(|error| format!("Replaced command {}: {error:#}", index + 1))?;
                    specs.push(spec);
                }
                a.redirects = specs.join("; ");
                Ok(())
            },
        }],
    },
    Section {
        title: "Machine and orchestrator",
        note: "",
        advanced: true,
        items: &[
            Item {
                id: "sandbox_region",
                name: "Region",
                hint: "Where sandboxes run: a Blaxel region.",
                kind: Kind::Text { placeholder: "us-was-1" },
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| a.machine.region.clone(),
                write: |a, v| {
                    if v.trim().is_empty() {
                        return Err("Enter a Blaxel region such as us-was-1.".into());
                    }
                    a.machine.region = v.trim().to_string();
                    Ok(())
                },
            },
            Item {
                id: "sandbox_memory",
                name: "Memory",
                hint: "For each new sandbox.",
                kind: Kind::Integer { unit: "MB" },
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| a.machine.memory_mb.to_string(),
                write: |a, v| {
                    a.machine.memory_mb = parse_int(v, 1024, 32768, "MB")? as u32;
                    Ok(())
                },
            },
            Item {
                id: "sandbox_owner",
                name: "Owner label",
                hint: "Shows whose sandbox is whose in a shared workspace.",
                kind: Kind::Text { placeholder: "None" },
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| a.machine.owner.clone(),
                write: |a, v| {
                    a.machine.owner = v.trim().to_string();
                    Ok(())
                },
            },
            Item {
                id: "sandbox_wake",
                name: "Wake sandboxes with",
                hint: "What resumes a task that is waiting.",
                kind: Kind::Segmented(&[("orchestrator", "Orchestrator"), ("blaxel", "Blaxel")]),
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| a.machine.scheduler.as_str().to_string(),
                write: |a, v| {
                    a.machine.scheduler = SchedulerKind::parse(v).ok_or_else(|| format!("{v:?} is not a way to wake sandboxes."))?;
                    Ok(())
                },
            },
            Item {
                id: "sandbox_orchestrator",
                name: "Orchestrator",
                hint: "The sandbox that coordinates the others.",
                kind: Kind::Text { placeholder: "tod-orchestrator" },
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| a.machine.orchestrator.clone(),
                write: |a, v| {
                    if v.trim().is_empty() {
                        return Err("The orchestrator needs a name.".into());
                    }
                    a.machine.orchestrator = v.trim().to_string();
                    Ok(())
                },
            },
            Item {
                id: "sandbox_orchestrator_volume",
                name: "Orchestrator volume",
                hint: "Keeps its data if the sandbox is remade. Empty: its own disk.",
                kind: Kind::Text { placeholder: "None: its own disk" },
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| a.machine.orchestrator_volume.clone(),
                write: |a, v| {
                    a.machine.orchestrator_volume = v.trim().to_string();
                    Ok(())
                },
            },
            Item {
                id: "sandbox_codex_sign_in",
                name: "Use this computer's Codex sign-in",
                hint: "Sandboxes get its short-lived access token, never the token that renews it.",
                kind: Kind::Switch,
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| super::model::on_off(a.codex_sign_in),
                write: |a, v| {
                    a.codex_sign_in = v == "on";
                    Ok(())
                },
            },
            Item {
                id: "sandbox_claude_token",
                name: "Give Claude its token by",
                hint: "The proxy keeps it out of the sandbox.",
                kind: Kind::Segmented(&[("proxy", "Proxy"), ("env", "Environment")]),
                needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
                read: |a| match a.machine.claude_token_via {
                    ClaudeTokenVia::Proxy => "proxy",
                    ClaudeTokenVia::Env => "env",
                }
                .to_string(),
                write: |a, v| {
                    a.machine.claude_token_via = match v {
                        "proxy" => ClaudeTokenVia::Proxy,
                        "env" => ClaudeTokenVia::Env,
                        other => return Err(format!("{other:?} is not a way to give Claude its token.")),
                    };
                    Ok(())
                },
            },
        ],
    },
];
