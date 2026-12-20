//! Keeps the configuration reference of the documentation site in step with the keys
//! `OperatorConfig` reads.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::OperatorConfig;

const REFERENCE: &str = include_str!("../../../docs/src/content/docs/reference/configuration.md");

/// A key as the reference names it: `.` between tables, `[]` after an array of tables, and
/// `<name>` for a table's entries named by the operator.
fn keys(schema: &Value) -> BTreeSet<String> {
    let defs = schema.get("$defs").and_then(Value::as_object).cloned();
    let mut keys = BTreeSet::new();
    collect(schema, "", defs.as_ref(), &mut keys);
    keys
}

fn resolve<'a>(schema: &'a Value, defs: Option<&'a Map<String, Value>>) -> &'a Value {
    let name = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix("#/$defs/"));
    match (name, defs) {
        (Some(name), Some(defs)) => resolve(&defs[name], Some(defs)),
        _ => schema,
    }
}

/// The schemas a value of `schema` may take, null left out.
fn branches<'a>(schema: &'a Value, defs: Option<&'a Map<String, Value>>) -> Vec<&'a Value> {
    let schema = resolve(schema, defs);
    let alternatives = ["oneOf", "anyOf", "allOf"]
        .iter()
        .filter_map(|k| schema.get(k).and_then(Value::as_array))
        .flatten()
        .collect::<Vec<_>>();
    if alternatives.is_empty() {
        return vec![schema];
    }
    alternatives
        .into_iter()
        .flat_map(|branch| branches(branch, defs))
        .filter(|branch| branch.get("type").and_then(Value::as_str) != Some("null"))
        .collect()
}

fn collect(
    schema: &Value,
    at: &str,
    defs: Option<&Map<String, Value>>,
    keys: &mut BTreeSet<String>,
) {
    for branch in branches(schema, defs) {
        if let Some(properties) = branch.get("properties").and_then(Value::as_object) {
            for (name, property) in properties {
                let key = if at.is_empty() {
                    name.clone()
                } else {
                    format!("{at}.{name}")
                };
                if !holds_keys(property, defs) {
                    keys.insert(key.clone());
                }
                collect(property, &key, defs, keys);
            }
        }
        if let Some(items) = branch.get("items").filter(|i| holds_keys(i, defs)) {
            collect(items, &format!("{at}[]"), defs, keys);
        }
        if let Some(entries) = branch
            .get("additionalProperties")
            .filter(|e| e.is_object() && holds_keys(e, defs))
        {
            collect(entries, &format!("{at}.<name>"), defs, keys);
        }
    }
}

/// Whether a value of `schema` is a table, or a list or map of tables, rather than a value.
fn holds_keys(schema: &Value, defs: Option<&Map<String, Value>>) -> bool {
    branches(schema, defs).into_iter().any(|branch| {
        branch.get("properties").is_some()
            || branch.get("items").is_some_and(|i| holds_keys(i, defs))
            || branch
                .get("additionalProperties")
                .is_some_and(|e| e.is_object() && holds_keys(e, defs))
    })
}

/// The keys the reference documents: the first cell of its table rows, in backticks.
fn documented(page: &str) -> BTreeSet<String> {
    page.lines()
        .filter_map(|line| line.trim().strip_prefix("| `"))
        .filter_map(|cell| cell.split_once('`').map(|(key, _)| key))
        .filter(|key| key.starts_with(|c: char| c.is_ascii_lowercase()) && !key.contains(' '))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_reference_documents_every_key_the_configuration_reads() {
    let schema = serde_json::to_value(schemars::schema_for!(OperatorConfig)).unwrap();

    let missing = keys(&schema)
        .difference(&documented(REFERENCE))
        .cloned()
        .collect::<Vec<_>>();

    assert!(
        missing.is_empty(),
        "docs/src/content/docs/reference/configuration.md lacks {missing:?}"
    );
}

#[test]
fn the_reference_documents_no_key_the_configuration_does_not_read() {
    let schema = serde_json::to_value(schemars::schema_for!(OperatorConfig)).unwrap();

    let unknown = documented(REFERENCE)
        .difference(&keys(&schema))
        .cloned()
        .collect::<Vec<_>>();

    assert!(
        unknown.is_empty(),
        "docs/src/content/docs/reference/configuration.md documents {unknown:?}, which the configuration does not read"
    );
}
