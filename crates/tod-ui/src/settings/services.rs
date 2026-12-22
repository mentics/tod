//! Read-only services agents in the cloud may use through this computer: a
//! Hatchet's runs, a Redis's keys, a web API's GET paths. The same
//! `[[service]]` list in `sandboxes.toml` that `tod-sandbox service` keeps
//! (`tod_store::fleet::sandbox::Sandboxes`, `doc/cloud-sandboxes/brokered-access.md`);
//! each entry is checked by `Service::validate`, the store's own rule, before
//! anything is written. A service's credential is saved on this machine under
//! the service's name (`set_service_token`), masked and never read back; a
//! service with a token command needs none.

use super::dyn_secrets::{Entry, Vault};
use super::model::{Doc, Field, Item, Kind, ListSpec, Section, Store, decode_rows, encode_rows};
use std::path::Path;
use tod_sandbox::service::{Kind as ServiceKind, Service};
use tod_store::fleet::sandbox::Sandboxes;

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Services {
    pub list: Vec<Service>,
}

impl Doc for Services {
    fn load(root: &Path, _store: &Store) -> Result<Self, String> {
        let sandboxes = Sandboxes::load(root).map_err(|error| format!("Could not read sandboxes.toml. {error:#}"))?;
        Ok(Self { list: sandboxes.services().map_err(|error| format!("{error:#}"))? })
    }

    fn save(&self, root: &Path, store: &Store) -> Result<(), String> {
        let mut sandboxes = Sandboxes::load(root).map_err(|error| format!("{error:#}"))?;
        let old = sandboxes.services().map_err(|error| format!("{error:#}"))?;
        sandboxes.replace_services(self.list.clone()).map_err(|error| format!("{error:#}"))?;
        // A service that is gone takes its saved credential with it; the removal is recorded.
        for gone in old.iter().filter(|s| !self.list.iter().any(|n| n.name == s.name)) {
            if sandboxes.has_service_token(&gone.name) {
                sandboxes.delete_service_token(&gone.name);
                if sandboxes.has_service_token(&gone.name) {
                    return Err(format!("The list was saved, but the credential store still holds the credential of {}.", gone.name));
                }
                super::secrets::record_change(store, &Credentials.field(&gone.name), "removed")
                    .map_err(|error| format!("The list was saved and the credential removed, but it could not be recorded in Activity: {error}"))?;
            }
        }
        Ok(())
    }
}

static FIELDS: &[Field] = &[
    Field { id: "name", label: "Name", placeholder: "What the agent asks for: hatchet-prod", choices: &[] },
    Field { id: "kind", label: "Kind", placeholder: "", choices: &[("hatchet", "Hatchet"), ("redis", "Redis"), ("api", "Web API")] },
    Field { id: "url", label: "Address", placeholder: "a host (api.example.com) or a full address (https://…, redis://host:6379)", choices: &[] },
    Field { id: "tenant", label: "Tenant", placeholder: "Hatchet only: the tenant id", choices: &[] },
    Field { id: "username", label: "User", placeholder: "Redis only: empty for the default user", choices: &[] },
    Field { id: "db", label: "Database number", placeholder: "Redis only", choices: &[] },
    Field { id: "allow", label: "Paths agents may read", placeholder: "Web API only: /api/v1/orgs, /api/v1/orgs/*", choices: &[] },
    Field { id: "auth_header", label: "Token header", placeholder: "Web API only: x-api-key. Empty sends Authorization: Bearer", choices: &[] },
    Field { id: "token_command", label: "Token command", placeholder: "Optional: a command this computer runs to print the token", choices: &[] },
];

static LIST: ListSpec = ListSpec {
    noun: "service",
    fields: FIELDS,
    ordered: false,
    summary: |v| if v[0].is_empty() { "New service".to_string() } else { format!("{} · {} · {}", v[0], v[1], v[2]) },
    blank: || vec!["".into(), "api".into(), "".into(), "".into(), "".into(), "".into(), "".into(), "".into(), "".into()],
};

fn optional(text: &str) -> Option<String> {
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

fn kind_of(text: &str) -> Result<ServiceKind, String> {
    match text.trim() {
        "hatchet" => Ok(ServiceKind::Hatchet),
        "redis" => Ok(ServiceKind::Redis),
        "api" => Ok(ServiceKind::Api),
        other => Err(format!("{other:?} is not a kind of service.")),
    }
}

/// A bare host gets its kind's scheme (`redis://` for Redis, else `https://`); a
/// full address keeps its own, which must suit the kind. Anything that is not a
/// host with an optional port and path is refused, saying why.
fn normalize_address(text: &str, kind: &ServiceKind) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("the address is empty.".into());
    }
    let redis = matches!(kind, ServiceKind::Redis);
    let (scheme, rest) = match text.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => (if redis { "redis" } else { "https" }.to_string(), text),
    };
    let allowed: &[&str] = if redis { &["redis", "rediss"] } else { &["https", "http"] };
    if !allowed.contains(&scheme.as_str()) {
        return Err(format!("the address {text:?} starts with {scheme}://, but {} needs {}.", if redis { "Redis" } else { "this kind" }, allowed.iter().map(|s| format!("{s}://")).collect::<Vec<_>>().join(" or ")));
    }
    if rest.contains("://") {
        return Err(format!("the address {text:?} has a second scheme (://) in it."));
    }
    if rest.chars().any(char::is_whitespace) {
        return Err(format!("the address {text:?} has a space in it."));
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !host.ends_with(']') => (name, Some(port)),
        _ => (host, None),
    };
    if name.is_empty() {
        return Err(format!("the address {text:?} has no host."));
    }
    if let Some(port) = port
        && port.parse::<u16>().is_err()
    {
        return Err(format!("the port {port:?} in {text:?} is not a number from 0 to 65535."));
    }
    Ok(format!("{scheme}://{rest}"))
}

fn write(doc: &mut Services, value: &str) -> Result<(), String> {
    let mut out: Vec<Service> = Vec::new();
    for (index, v) in decode_rows(value)?.into_iter().enumerate() {
        let n = index + 1;
        let db = match optional(&v[5]) {
            Some(text) => Some(text.parse::<u32>().map_err(|_| format!("Service {n}: the database number {text:?} is not a number."))?),
            None => None,
        };
        let kind = kind_of(&v[1]).map_err(|e| format!("Service {n}: {e}"))?;
        let service = Service {
            name: v[0].trim().to_string(),
            kind,
            url: normalize_address(&v[2], &kind).map_err(|e| format!("Service {n}: {e}"))?,
            tenant: optional(&v[3]),
            username: optional(&v[4]),
            tls_name: None,
            db,
            allow: v[6].split([',', '\n']).map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect(),
            auth_header: optional(&v[7]),
            token_command: optional(&v[8]),
        };
        service.validate().map_err(|error| format!("Service {n}: {error:#}."))?;
        if out.iter().any(|s| s.name == service.name) {
            return Err(format!("Service {n}: {} is already used by another entry.", service.name));
        }
        out.push(service);
    }
    // A field the editor does not show (a Redis TLS name) stays as saved.
    for service in &mut out {
        if let Some(kept) = doc.list.iter().find(|s| s.name == service.name) {
            service.tls_name = kept.tls_name.clone();
        }
    }
    doc.list = out;
    Ok(())
}

pub static SECTIONS: &[Section<Services>] = &[Section {
    title: "Services",
    note: "Read-only: an agent can ask for a fixed list of actions on each, never run a command on it. A call is made on this computer, with the credential below, so the service sees you.",
    advanced: false,
    items: &[Item {
        id: "services",
        name: "Services",
        hint: "Hatchet, Redis or a web API an agent can ask for by name.",
        kind: Kind::List(&LIST),
        needs: None,
        read: |d| {
            encode_rows(
                &d.list
                    .iter()
                    .map(|s| {
                        vec![
                            s.name.clone(),
                            s.kind.name().to_string(),
                            s.url.clone(),
                            s.tenant.clone().unwrap_or_default(),
                            s.username.clone().unwrap_or_default(),
                            s.db.map(|d| d.to_string()).unwrap_or_default(),
                            s.allow.join(", "),
                            s.auth_header.clone().unwrap_or_default(),
                            s.token_command.clone().unwrap_or_default(),
                        ]
                    })
                    .collect::<Vec<_>>(),
            )
        },
        write,
    }],
}];

/// Each service's saved credential, kept on this machine under its name.
pub struct Credentials;

impl Vault for Credentials {
    fn field(&self, label: &str) -> String {
        format!("Credential of service {label}")
    }

    fn entries(&self, root: &Path) -> Result<Vec<Entry>, String> {
        let sandboxes = Sandboxes::load(root).map_err(|error| format!("{error:#}"))?;
        Ok(sandboxes
            .services()
            .map_err(|error| format!("{error:#}"))?
            .into_iter()
            .map(|s| Entry {
                set: sandboxes.has_service_token(&s.name),
                hint: match &s.token_command {
                    Some(_) => "Has a token command, which is looked at after a saved one".to_string(),
                    None => format!("The token for {}", s.url),
                },
                key: s.name.clone(),
                label: s.name,
            })
            .collect())
    }

    fn set(&self, root: &Path, key: &str, value: &str) -> Result<(), String> {
        Sandboxes::load(root).map_err(|error| format!("{error:#}"))?.set_service_token(key, value).map_err(|error| format!("{error:#}"))
    }

    fn delete(&self, root: &Path, key: &str) -> Result<(), String> {
        Sandboxes::load(root).map_err(|error| format!("{error:#}"))?.delete_service_token(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_a_bare_host_or_a_full_url_with_one_scheme() {
        let api = ServiceKind::Api;
        assert_eq!(normalize_address("api.example.com", &api).unwrap(), "https://api.example.com");
        assert_eq!(normalize_address(" https://api.example.com/x ", &api).unwrap(), "https://api.example.com/x");
        assert_eq!(normalize_address("cache:6379", &ServiceKind::Redis).unwrap(), "redis://cache:6379");
        assert_eq!(normalize_address("rediss://cache:6379", &ServiceKind::Redis).unwrap(), "rediss://cache:6379");
        assert!(normalize_address("https://https://a.com", &api).unwrap_err().contains("second scheme"));
        assert!(normalize_address("redis://a", &api).unwrap_err().contains("needs https://"));
        assert!(normalize_address("https://", &api).unwrap_err().contains("no host"));
        assert!(normalize_address("a b.com", &api).unwrap_err().contains("space"));
        assert!(normalize_address("a.com:port", &api).unwrap_err().contains("port"));
        assert!(normalize_address("", &api).unwrap_err().contains("empty"));
    }

    fn row(name: &str, kind: &str, url: &str, tenant: &str, allow: &str) -> String {
        encode_rows(&[vec![name.into(), kind.into(), url.into(), tenant.into(), "".into(), "".into(), allow.into(), "".into(), "".into()]])
    }

    #[test]
    fn an_entry_is_kept_as_the_store_checks_it() {
        let mut doc = Services::default();
        let item = &SECTIONS[0].items[0];
        let api = row("flagship", "api", "https://api.example.com", "", "/api/v1/orgs, /api/v1/orgs/*");
        (item.write)(&mut doc, &api).unwrap();
        assert_eq!(doc.list[0].allow, ["/api/v1/orgs", "/api/v1/orgs/*"]);
        assert_eq!((item.read)(&doc), api);
        // The store's own rules, shown as it says them.
        assert!((item.write)(&mut doc, &row("flagship", "api", "https://api.example.com", "", "")).unwrap_err().contains("needs `allow`"));
        assert!((item.write)(&mut doc, &row("h", "hatchet", "https://h.example.com", "", "")).unwrap_err().contains("tenant"));
        assert!((item.write)(&mut doc, &row("bad name", "api", "https://a", "", "/x")).unwrap_err().contains("letters, digits"));
        let twice = encode_rows(&[decode_rows(&api).unwrap().remove(0), decode_rows(&api).unwrap().remove(0)]);
        assert!((item.write)(&mut doc, &twice).unwrap_err().contains("already used"));
        assert_eq!(doc.list.len(), 1, "a refused list leaves the saved one");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_list_round_trips_and_a_credential_is_set_and_goes_with_its_service() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-services-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = Services::load(&dir, &None).unwrap();
        assert!(doc.list.is_empty());
        (SECTIONS[0].items[0].write)(&mut doc, &row("flagship", "api", "https://api.example.com", "", "/api/*")).unwrap();
        doc.save(&dir, &None).unwrap();
        assert_eq!(Services::load(&dir, &None).unwrap(), doc);
        assert!(!Credentials.entries(&dir).unwrap()[0].set);
        Credentials.set(&dir, "flagship", "secret-token-value").unwrap();
        assert!(Credentials.entries(&dir).unwrap()[0].set);
        assert!(!std::fs::read_to_string(dir.join("sandboxes.toml")).unwrap().contains("secret-token-value"));
        (SECTIONS[0].items[0].write)(&mut doc, &encode_rows(&[])).unwrap();
        let error = doc.save(&dir, &None).unwrap_err();
        assert!(error.contains("could not be recorded in Activity"), "{error}");
        assert!(Services::load(&dir, &None).unwrap().list.is_empty());
        assert!(!Sandboxes::load(&dir).unwrap().has_service_token("flagship"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
