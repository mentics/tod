//! A generator's settings as a form of plain text values: where its items come
//! from, which ones, and where an accepted one goes. The Linear filter and sort
//! are the query texts their editors use (`tod_integration::linear_query`,
//! `linear_sort`).

use super::{find, settle};
use crate::generator::{config_schema_for_type, refresh_generator, save_generator_config};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
pub use tod_integration::{ConfigField, ConfigFieldType};
use tod_integration::{LinearDataSource, linear_query, linear_sort};
use tod_store::fleet::FleetStore;
use tod_store::outline::{Capability, OutlineMutation};
use uuid::Uuid;

/// A generator's stored settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Generator {
    pub source: Option<String>,
    /// By field name; a Boolean is "true" or "false".
    pub values: BTreeMap<String, String>,
    /// How its last refresh went, and why it failed.
    pub status: Option<String>,
    pub error: Option<String>,
    /// Where an accepted item goes: a node's id, or empty.
    pub accept_to: String,
    pub accept: Vec<Capability>,
}

/// What a field's value is written in, for the two that are not plain.
fn custom_key(field: &ConfigField) -> Option<&'static str> {
    match &field.field_type {
        ConfigFieldType::Custom { type_hint, .. } if type_hint == FILTERS => Some(linear_query::QUERY_KEY),
        ConfigFieldType::Custom { type_hint, .. } if type_hint == SORT => Some(linear_sort::SORT_KEY),
        _ => None,
    }
}

const FILTERS: &str = "linear_filter_fields";
const SORT: &str = "linear_sort_fields";

fn query_fields(fleet: &FleetStore) -> Vec<linear_query::QueryField> {
    let cache = LinearDataSource::with_data_root(fleet.paths().root().to_path_buf()).get_cached_introspection();
    linear_query::fields(cache.as_ref())
}

/// The fields of `source`'s form.
pub fn fields(source: &str) -> Vec<ConfigField> {
    config_schema_for_type(source).map(|schema| schema.fields).unwrap_or_default()
}

fn stored(fleet: &FleetStore, node: Uuid) -> Result<Option<(String, Map<String, Value>, Generator)>, String> {
    let config = fleet.get_generator_config(node).map_err(|e| format!("Could not read the generator: {e:#}"))?;
    let Some(config) = config else { return Ok(None) };
    let map = serde_json::from_str(&config.config_json)
        .map_err(|e| format!("The generator's stored settings are not valid: {e}"))?;
    let rest = Generator {
        source: Some(config.data_source_type.clone()),
        status: config.last_refresh_status,
        error: config.last_refresh_error,
        accept_to: config.accept_destination_node_id.map(|id| id.to_string()).unwrap_or_default(),
        accept: config.accept_capabilities,
        ..Default::default()
    };
    Ok(Some((config.data_source_type, map, rest)))
}

/// The stored filters as one query, and those the query language cannot write.
fn filters(
    stored: &Map<String, Value>,
    own: &[ConfigField],
    known: &[linear_query::QueryField],
) -> (String, Map<String, Value>) {
    let mut left: Map<String, Value> = stored
        .iter()
        .filter(|(key, value)| {
            !value.is_null()
                && !own.iter().any(|f| f.name == **key)
                && (tod_integration::is_linear_filter_key(key) || *key == linear_query::QUERY_KEY)
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    tod_integration::migrate_legacy_filter_keys(&mut left);
    let mut parts: Vec<String> = Vec::new();
    if let Some(query) = left.remove(linear_query::QUERY_KEY).as_ref().and_then(Value::as_str) {
        parts.push(query.trim().to_string());
    }
    for key in left.keys().cloned().collect::<Vec<_>>() {
        if let Some(query) = linear_query::decompile_entry(&key, &left[&key], known) {
            left.remove(&key);
            parts.push(query);
        }
    }
    parts.retain(|part| !part.is_empty());
    if parts.len() > 1 {
        for part in &mut parts {
            if matches!(linear_query::parse(part, known), Ok(Some(linear_query::Expr::Or(_)))) {
                *part = format!("({part})");
            }
        }
    }
    (parts.join(" AND "), left)
}

pub fn load(fleet: &FleetStore, node: Uuid) -> Result<Generator, String> {
    let Some((source, map, mut out)) = stored(fleet, node)? else { return Ok(Generator::default()) };
    let own = fields(&source);
    for field in &own {
        let value = match custom_key(field) {
            Some(linear_query::QUERY_KEY) => filters(&map, &own, &query_fields(fleet)).0,
            Some(key) => map.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_string(),
            None => match map.get(&field.name) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            },
        };
        out.values.insert(field.name.clone(), value);
    }
    Ok(out)
}

/// Save the form, and fetch its items when what they are changed. A failed
/// fetch is kept with the generator (`Generator::error`), not an error here:
/// the settings were saved.
pub fn save(fleet: &FleetStore, node: Uuid, source: &str, values: &BTreeMap<String, String>) -> Result<(), String> {
    let own = fields(source);
    let value = |field: &ConfigField| values.get(&field.name).map(|v| v.trim()).unwrap_or_default().to_string();
    let missing: Vec<_> = own.iter().filter(|f| f.required && value(f).is_empty()).map(|f| f.label.clone()).collect();
    if !missing.is_empty() {
        return Err(format!("Fill in required fields: {}", missing.join(", ")));
    }
    let before = stored(fleet, node)?.filter(|(was, ..)| was == source).map(|(_, map, _)| map).unwrap_or_default();
    // The workspace is found by a refresh, not typed.
    let mut map: Map<String, Value> =
        before.iter().filter(|(key, _)| *key == "workspace_slug").map(|(k, v)| (k.clone(), v.clone())).collect();
    for field in &own {
        let text = value(field);
        let key = match custom_key(field) {
            Some(linear_query::QUERY_KEY) => {
                let known = query_fields(fleet);
                linear_query::parse(&text, &known).map_err(|e| format!("Filter query: {e}"))?;
                map.extend(filters(&before, &own, &known).1);
                linear_query::QUERY_KEY
            }
            Some(key) => {
                linear_sort::parse(&text).map_err(|e| format!("Sort: {e}"))?;
                key
            }
            None => &field.name,
        };
        if matches!(field.field_type, ConfigFieldType::Boolean) {
            map.insert(key.into(), Value::Bool(text == "true"));
        } else if !text.is_empty() {
            // An optional field left empty is absent, which is not the same as empty.
            map.insert(key.into(), Value::String(text));
        }
    }
    if save_generator_config(fleet, node, source, &Value::Object(map).to_string())? {
        refresh(fleet, node)?;
    }
    Ok(())
}

/// Fetch the items now. How it went is kept with the generator.
pub fn refresh(fleet: &FleetStore, node: Uuid) -> Result<(), String> {
    match refresh_generator(fleet, node) {
        Err(e) if load(fleet, node)?.error.is_none() => Err(e.to_string()),
        _ => settle(fleet, "Could not read the generator back"),
    }
}

/// Where an accepted item goes (a node's id or slug, or nowhere) and what is
/// turned on for it there.
pub fn save_accept(fleet: &FleetStore, node: Uuid, to: &str, accept: Vec<Capability>) -> Result<(), String> {
    const WHAT: &str = "Could not save where accepted items go";
    let to = to.trim();
    let destination = if to.is_empty() { None } else { Some(find(fleet, to)?) };
    fleet
        .enqueue_outline(OutlineMutation::SetGeneratorAcceptConfig {
            node_id: node,
            destination_node_id: destination,
            capabilities: accept,
        })
        .map_err(|e| format!("{WHAT}: {e}"))?;
    settle(fleet, WHAT)
}
