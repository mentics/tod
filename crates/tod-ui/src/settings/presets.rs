//! Environment presets: ready-made services to add to a task's environment.
//! The user's own are `environment-presets.toml` in the data root
//! (`tod_store::environment_presets`), the file the existing app's editor
//! keeps; tod ships others, and one with the same id replaces it. The secret
//! itself is entered on the task, never here. Each preset is checked as the
//! entry it makes (`Entry::validate`) before anything is written.

use super::model::{Doc, Field, Item, Kind, ListSpec, Section, Store, decode_rows, encode_rows};
use std::{collections::BTreeMap, path::Path};
use tod_store::environment_presets::{self as presets, Preset};

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Presets {
    pub list: Vec<Preset>,
}

impl Doc for Presets {
    fn load(root: &Path, _store: &Store) -> Result<Self, String> {
        Ok(Self { list: presets::user_presets(root).map_err(|error| format!("Could not read your presets. {error:#}"))? })
    }

    fn save(&self, root: &Path, _store: &Store) -> Result<(), String> {
        presets::save_user_presets(root, &self.list).map_err(|error| format!("{error:#}"))
    }
}

static FIELDS: &[Field] = &[
    Field { id: "label", label: "Service", placeholder: "My API", choices: &[] },
    Field { id: "id", label: "Id", placeholder: "my-api (a bundled id replaces it)", choices: &[] },
    Field { id: "env_var", label: "Variable", placeholder: "MY_API_KEY", choices: &[] },
    Field { id: "hosts", label: "Hosts", placeholder: "api.example.com (exact names, separated by commas)", choices: &[] },
    Field { id: "sent_as", label: "Sent as", placeholder: "", choices: &[("bearer", "Bearer token"), ("header", "A header"), ("basic", "Basic")] },
    Field { id: "header", label: "Header", placeholder: "x-api-key (for A header)", choices: &[] },
    Field { id: "user", label: "User name", placeholder: "For Basic", choices: &[] },
    Field { id: "test_url", label: "Test address", placeholder: "https://{host}/v1/me (optional)", choices: &[] },
    Field { id: "description", label: "Description", placeholder: "What it is for", choices: &[] },
];

static LIST: ListSpec = ListSpec {
    noun: "preset",
    fields: FIELDS,
    ordered: false,
    summary: |v| if v[1].is_empty() { "New preset".to_string() } else { format!("{} · {}", if v[0].is_empty() { &v[1] } else { &v[0] }, v[2]) },
    blank: || vec!["".into(), "".into(), "".into(), "".into(), "bearer".into(), "".into(), "".into(), "".into(), "".into()],
};

/// `bearer`, `header:<Name>` or `basic:<user>` as the three fields.
fn split_auth(auth: &str) -> (&'static str, String, String) {
    match auth.split_once(':') {
        Some(("header", name)) => ("header", name.to_string(), String::new()),
        Some(("basic", user)) => ("basic", String::new(), user.to_string()),
        _ => ("bearer", String::new(), String::new()),
    }
}

fn write(doc: &mut Presets, value: &str) -> Result<(), String> {
    let mut out: Vec<Preset> = Vec::new();
    for (index, v) in decode_rows(value)?.into_iter().enumerate() {
        let n = index + 1;
        let id = v[1].trim().to_string();
        let auth = match v[4].trim() {
            "bearer" => "bearer".to_string(),
            "header" if v[5].trim().is_empty() => return Err(format!("Preset {n}: name the header it is sent in.")),
            "header" => format!("header:{}", v[5].trim()),
            "basic" if v[6].trim().is_empty() => return Err(format!("Preset {n}: Basic needs a user name.")),
            "basic" => format!("basic:{}", v[6].trim()),
            other => return Err(format!("Preset {n}: {other:?} is not a way to send it.")),
        };
        // What the editor does not show (a variable name, default variables) stays as saved.
        let kept = doc.list.iter().find(|p| p.id == id);
        out.push(Preset {
            id,
            label: v[0].trim().to_string(),
            description: v[8].trim().to_string(),
            hosts: v[3].split([',', ' ', '\n']).map(str::trim).filter(|h| !h.is_empty()).map(String::from).collect(),
            auth,
            name: kept.map(|p| p.name.clone()).unwrap_or_default(),
            env_var: v[2].trim().to_string(),
            test_url: Some(v[7].trim().to_string()).filter(|u| !u.is_empty()),
            variables: kept.map(|p| p.variables.clone()).unwrap_or_else(BTreeMap::new),
            user_defined: true,
        });
        if out[index].label.is_empty() {
            return Err(format!("Preset {n}: the service needs a name."));
        }
    }
    // The store's own rules, so a refusal reads as it does anywhere else.
    let mut seen = std::collections::HashSet::new();
    for (index, preset) in out.iter().enumerate() {
        let n = index + 1;
        if preset.id.is_empty() || !preset.id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
            return Err(format!("Preset {n}: an id is letters, digits, “-” and “_”."));
        }
        if !seen.insert(preset.id.as_str()) {
            return Err(format!("Preset {n}: the id {} is already used by another entry.", preset.id));
        }
        preset.to_entry().validate().map_err(|error| format!("Preset {n}: {error:#}."))?;
    }
    doc.list = out;
    Ok(())
}

pub static SECTIONS: &[Section<Presets>] = &[Section {
    title: "Presets",
    note: "A preset fills in an entry on a task’s environment: the variable, the hosts it is used with and how it is sent. The secret itself is entered on the task. A preset with the id of one tod ships replaces it.",
    advanced: false,
    items: &[Item {
        id: "environment_presets",
        name: "Presets",
        hint: "One for each service.",
        kind: Kind::List(&LIST),
        needs: None,
        read: |d| {
            encode_rows(
                &d.list
                    .iter()
                    .map(|p| {
                        let (kind, header, user) = split_auth(&p.auth);
                        vec![
                            p.label.clone(),
                            p.id.clone(),
                            p.env_var.clone(),
                            p.hosts.join(", "),
                            kind.to_string(),
                            header,
                            user,
                            p.test_url.clone().unwrap_or_default(),
                            p.description.clone(),
                        ]
                    })
                    .collect::<Vec<_>>(),
            )
        },
        write,
    }],
}];

/// What tod ships, for the page's note: the ids a preset of your own may replace.
pub fn bundled_ids() -> String {
    presets::bundled().iter().map(|p| p.id.clone()).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(label: &str, id: &str, kind: &str, header: &str) -> String {
        encode_rows(&[vec![label.into(), id.into(), "MY_API_KEY".into(), "api.example.com".into(), kind.into(), header.into(), "".into(), "https://{host}/me".into(), "d".into()]])
    }

    #[test]
    fn a_preset_is_kept_as_the_store_checks_it() {
        let mut doc = Presets::default();
        let item = &SECTIONS[0].items[0];
        let mine = row("My API", "my-api", "header", "x-api-key");
        (item.write)(&mut doc, &mine).unwrap();
        assert_eq!(doc.list[0].auth, "header:x-api-key");
        assert_eq!((item.read)(&doc), mine);
        assert!((item.write)(&mut doc, &row("My API", "my-api", "header", "")).unwrap_err().contains("name the header"));
        assert!((item.write)(&mut doc, &row("My API", "my api", "bearer", "")).unwrap_err().contains("letters, digits"));
        let bad_host = encode_rows(&[vec!["x".into(), "x".into(), "X_KEY".into(), "*.example.com".into(), "bearer".into(), "".into(), "".into(), "".into(), "".into()]]);
        assert!((item.write)(&mut doc, &bad_host).unwrap_err().contains("exact host"));
        let twice = encode_rows(&[decode_rows(&mine).unwrap().remove(0), decode_rows(&mine).unwrap().remove(0)]);
        assert!((item.write)(&mut doc, &twice).unwrap_err().contains("already used"));
        assert_eq!(doc.list.len(), 1, "a refused list leaves the saved one");
    }

    #[test]
    fn the_list_round_trips_through_the_users_file_and_keeps_what_it_does_not_show() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-presets-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = Presets::load(&dir, &None).unwrap();
        assert!(doc.list.is_empty());
        (SECTIONS[0].items[0].write)(&mut doc, &row("My API", "my-api", "bearer", "")).unwrap();
        doc.list[0].variables.insert("REGION".into(), "us".into());
        doc.save(&dir, &None).unwrap();
        let mut loaded = Presets::load(&dir, &None).unwrap();
        assert_eq!(loaded.list[0].variables.get("REGION").map(String::as_str), Some("us"));
        // Editing the entry in place keeps its variables.
        (SECTIONS[0].items[0].write)(&mut loaded, &row("My API 2", "my-api", "bearer", "")).unwrap();
        assert_eq!(loaded.list[0].variables.len(), 1);
        assert!(bundled_ids().contains("growthbook"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
