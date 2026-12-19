//! The databases an agent in the cloud may ask for by name: `[[database]]` in
//! the data root's `sandboxes.toml` (`tod_store::fleet::sandbox::Sandboxes`,
//! `doc/cloud-sandboxes/database-access.md`), the same list the old app's
//! Databases editor keeps. Each entry is checked by `Database::validate`, the
//! store's own rule, before anything is written.

use super::model::{Doc, Field, Item, Kind, ListSpec, Section, Store, decode_rows, encode_rows};
use std::path::Path;
use tod_sandbox::database::{DEFAULT_SANDBOX_PORT, Database};
use tod_store::fleet::sandbox::Sandboxes;

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Databases {
    pub list: Vec<Database>,
}

impl Doc for Databases {
    fn load(root: &Path, _store: &Store) -> Result<Self, String> {
        let sandboxes = Sandboxes::load(root).map_err(|error| format!("Could not read sandboxes.toml. {error:#}"))?;
        Ok(Self { list: sandboxes.databases().map_err(|error| format!("{error:#}"))? })
    }

    fn save(&self, root: &Path, _store: &Store) -> Result<(), String> {
        let mut sandboxes = Sandboxes::load(root).map_err(|error| format!("{error:#}"))?;
        sandboxes.replace_databases(self.list.clone()).map_err(|error| format!("{error:#}"))
    }

    fn files(root: &Path) -> Vec<std::path::PathBuf> {
        vec![root.join("sandboxes.toml")]
    }

    fn page() -> &'static str {
        "Databases and services"
    }
}

static FIELDS: &[Field] = &[
    Field { id: "name", label: "Name", placeholder: "What the agent asks for: prod", choices: &[] },
    Field { id: "host", label: "Host", placeholder: "The server’s own name", choices: &[] },
    Field { id: "port", label: "Port", placeholder: "5432", choices: &[] },
    Field { id: "user", label: "User", placeholder: "The user the login is for", choices: &[] },
    Field { id: "dbname", label: "Database", placeholder: "", choices: &[] },
    Field { id: "region", label: "AWS region", placeholder: "us-east-1", choices: &[] },
    Field { id: "profile", label: "AWS profile", placeholder: "Empty for the default", choices: &[] },
    Field { id: "sandbox_port", label: "Port in the sandbox", placeholder: "15432", choices: &[] },
];

static LIST: ListSpec = ListSpec {
    noun: "database",
    fields: FIELDS,
    ordered: false,
    summary: |v| {
        if v[0].is_empty() {
            "New database".to_string()
        } else {
            format!("{} · {}:{}/{}", v[0], v[1], v[2], v[4])
        }
    },
    blank: || vec!["".into(), "".into(), "5432".into(), "".into(), "".into(), "".into(), "".into(), DEFAULT_SANDBOX_PORT.to_string()],
};

fn port(what: &str, text: &str, default: u16) -> Result<u16, String> {
    let text = text.trim();
    if text.is_empty() { Ok(default) } else { text.parse().map_err(|_| format!("{what} {text:?} is not a port number.")) }
}

fn write(doc: &mut Databases, value: &str) -> Result<(), String> {
    let mut out: Vec<Database> = Vec::new();
    for (index, v) in decode_rows(value)?.into_iter().enumerate() {
        let n = index + 1;
        let required = |what: &str, text: &str| {
            let text = text.trim();
            if text.is_empty() { Err(format!("Database {n}: the {what} is empty.")) } else { Ok(text.to_string()) }
        };
        let database = Database {
            name: required("name", &v[0])?,
            host: required("host", &v[1])?,
            port: port(&format!("Database {n}: the port"), &v[2], 5432)?,
            user: required("user", &v[3])?,
            dbname: required("database", &v[4])?,
            region: required("region", &v[5])?,
            profile: Some(v[6].trim().to_string()).filter(|p| !p.is_empty()),
            sandbox_port: port(&format!("Database {n}: the sandbox port"), &v[7], DEFAULT_SANDBOX_PORT)?,
        };
        database.validate().map_err(|error| format!("Database {n}: {error:#}."))?;
        if out.iter().any(|d| d.name == database.name) {
            return Err(format!("Database {n}: {} is already used by another entry.", database.name));
        }
        out.push(database);
    }
    doc.list = out;
    Ok(())
}

pub static SECTIONS: &[Section<Databases>] = &[Section {
    title: "Databases",
    note: "Agents sign in with a short-lived AWS login, made on this computer. A task in the cloud learns the names the next time it wakes, and this computer must be on, with tod running, to answer its logins.",
    advanced: false,
    items: &[Item {
        id: "databases",
        name: "Databases",
        hint: "The databases an agent can ask for by name.",
        kind: Kind::List(&LIST),
        needs: None,
        read: |d| {
            encode_rows(
                &d.list
                    .iter()
                    .map(|d| {
                        vec![
                            d.name.clone(),
                            d.host.clone(),
                            d.port.to_string(),
                            d.user.clone(),
                            d.dbname.clone(),
                            d.region.clone(),
                            d.profile.clone().unwrap_or_default(),
                            d.sandbox_port.to_string(),
                        ]
                    })
                    .collect::<Vec<_>>(),
            )
        },
        write,
    }],
}];

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> String {
        encode_rows(&[vec![name.into(), "db.example.com".into(), "5432".into(), "app".into(), "main".into(), "us-east-1".into(), "".into(), "15432".into()]])
    }

    #[test]
    fn an_entry_is_kept_as_the_store_checks_it() {
        let mut doc = Databases::default();
        let item = &SECTIONS[0].items[0];
        (item.write)(&mut doc, &entry("prod")).unwrap();
        assert_eq!(doc.list.len(), 1);
        assert_eq!((item.read)(&doc), entry("prod"));
        // The store's name rule, shown as it says it.
        assert!((item.write)(&mut doc, &entry("pro d")).unwrap_err().contains("letters, digits"));
        // A bad port is refused and the saved list is left as it was.
        let bad = encode_rows(&[vec!["a".into(), "h".into(), "x".into(), "u".into(), "d".into(), "r".into(), "".into(), "15432".into()]]);
        assert!((item.write)(&mut doc, &bad).unwrap_err().contains("not a port"));
        assert_eq!(doc.list[0].name, "prod");
        let twice = encode_rows(&[decode_rows(&entry("a")).unwrap().remove(0), decode_rows(&entry("a")).unwrap().remove(0)]);
        assert!((item.write)(&mut doc, &twice).unwrap_err().contains("already used"));
    }

    #[test]
    fn the_list_round_trips_through_sandboxes_toml() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-databases-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = Databases::load(&dir, &None).unwrap();
        assert!(doc.list.is_empty());
        (SECTIONS[0].items[0].write)(&mut doc, &entry("prod")).unwrap();
        doc.save(&dir, &None).unwrap();
        assert_eq!(Databases::load(&dir, &None).unwrap(), doc);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
