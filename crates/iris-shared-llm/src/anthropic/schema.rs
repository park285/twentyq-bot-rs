use std::mem;

use serde_json::{Map, Value, json};
use thiserror::Error;

const ANNOTATIONS: [&str; 2] = ["description", "title"];
const SUPPORTED: [&str; 17] = [
    "$defs",
    "$ref",
    "additionalProperties",
    "allOf",
    "anyOf",
    "const",
    "description",
    "enum",
    "format",
    "items",
    "minItems",
    "oneOf",
    "pattern",
    "properties",
    "required",
    "title",
    "type",
];
const CONSTRAINING: [&str; 5] = ["type", "anyOf", "allOf", "enum", "const"];
const STRING_FORMATS: [&str; 10] = [
    "date-time",
    "time",
    "date",
    "duration",
    "email",
    "hostname",
    "uri",
    "ipv4",
    "ipv6",
    "uuid",
];

type Members = Map<String, Value>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum SchemaError {
    #[error("claude response JSON schema is empty")]
    Empty,
    #[error("claude response JSON schema has no constraint")]
    Unconstrained,
}

impl SchemaError {
    pub const fn kind(&self) -> crate::ErrorKind {
        crate::ErrorKind::InvalidRequest
    }
}

pub fn output_config(effort: &str, schema: Option<&Members>) -> Result<Members, SchemaError> {
    let mut config = Map::new();
    if !effort.is_empty() {
        config.insert("effort".to_owned(), Value::String(effort.to_owned()));
    }
    if let Some(schema) = schema {
        let mut format = Map::new();
        format.insert("schema".to_owned(), Value::Object(output_schema(schema)?));
        format.insert("type".to_owned(), Value::String("json_schema".to_owned()));
        config.insert("format".to_owned(), Value::Object(format));
    }
    Ok(config)
}

pub fn output_schema(schema: &Members) -> Result<Members, SchemaError> {
    if schema.is_empty() {
        return Err(SchemaError::Empty);
    }
    let mut root = split_type_union(schema);
    restrict(&mut root);
    match root {
        Value::Object(members) if !members.is_empty() => Ok(members),
        _ => Err(SchemaError::Unconstrained),
    }
}

fn restrict(schema: &mut Value) {
    let Value::Object(members) = schema else {
        return;
    };
    if let Some(reference) = members.remove("$ref") {
        *members = Map::from_iter([("$ref".to_owned(), reference)]);
        return;
    }
    let mut moved;
    (*members, moved) = mem::take(members)
        .into_iter()
        .partition(|(key, _)| SUPPORTED.contains(&key.as_str()));
    if let Some(variants) = members.remove("oneOf") {
        members.entry("anyOf").or_insert(variants);
    }
    restrict_children(members);
    if !CONSTRAINING.iter().any(|key| members.contains_key(*key)) {
        members.clear();
        return;
    }
    match members.get("type").and_then(Value::as_str) {
        Some("object") => close_object(members),
        Some("string") => move_if(members, &mut moved, "format", |format| {
            format
                .as_str()
                .is_none_or(|format| !STRING_FORMATS.contains(&format))
        }),
        Some("array") => move_if(members, &mut moved, "minItems", |count| {
            count.as_u64().is_none_or(|count| count > 1)
        }),
        _ => {}
    }
    describe(members, &moved);
}

fn restrict_children(members: &mut Members) {
    for (key, child) in members {
        match (key.as_str(), child) {
            ("$defs" | "properties", Value::Object(children)) => {
                children.values_mut().for_each(restrict);
            }
            ("allOf", Value::Array(children)) => children.iter_mut().for_each(restrict),
            ("anyOf", Value::Array(children)) => {
                children.iter_mut().for_each(restrict);
                children.retain(|child| child.as_object().is_none_or(|child| !child.is_empty()));
            }
            ("items" | "additionalProperties", child) => restrict(child),
            _ => {}
        }
    }
}

fn close_object(members: &mut Members) {
    if members.contains_key("properties") || !members.contains_key("additionalProperties") {
        members.entry("properties").or_insert_with(|| json!({}));
        members.insert("additionalProperties".to_owned(), Value::Bool(false));
    }
}

fn move_if(
    members: &mut Members,
    moved: &mut Members,
    key: &str,
    unsupported: impl FnOnce(&Value) -> bool,
) {
    if members.get(key).is_some_and(unsupported)
        && let Some((key, value)) = members.remove_entry(key)
    {
        moved.insert(key, value);
    }
}

fn describe(members: &mut Members, moved: &Members) {
    if moved.is_empty() {
        return;
    }
    let parts: Vec<String> = moved
        .iter()
        .map(|(key, value)| match value {
            Value::String(text) => format!("{key}: {text}"),
            other => format!("{key}: {other}"),
        })
        .collect();
    let summary = format!("{{{}}}", parts.join(", "));
    let text = match members.get("description").and_then(Value::as_str) {
        Some(existing) => format!("{existing}\n\n{summary}"),
        None => summary,
    };
    members.insert("description".to_owned(), Value::String(text));
}

pub fn type_unions_to_any_of(value: &Value) -> Value {
    match value {
        Value::Object(members) => split_type_union(members),
        Value::Array(items) => Value::Array(items.iter().map(type_unions_to_any_of).collect()),
        other => other.clone(),
    }
}

fn split_type_union(members: &Members) -> Value {
    let converted: Members = members
        .iter()
        .map(|(key, child)| {
            let value = match (key.as_str(), child) {
                (
                    "properties" | "patternProperties" | "$defs" | "definitions"
                    | "dependentSchemas" | "dependencies",
                    Value::Object(schemas),
                ) => Value::Object(
                    schemas
                        .iter()
                        .map(|(name, schema)| (name.clone(), type_unions_to_any_of(schema)))
                        .collect(),
                ),
                (
                    "items"
                    | "prefixItems"
                    | "additionalItems"
                    | "contains"
                    | "unevaluatedItems"
                    | "additionalProperties"
                    | "unevaluatedProperties"
                    | "propertyNames"
                    | "anyOf"
                    | "oneOf"
                    | "allOf"
                    | "not"
                    | "if"
                    | "then"
                    | "else"
                    | "contentSchema",
                    _,
                ) => type_unions_to_any_of(child),
                _ => child.clone(),
            };
            (key.clone(), value)
        })
        .collect();
    let Some(Value::Array(types)) = converted.get("type") else {
        return Value::Object(converted);
    };
    let mut outer: Members = converted
        .iter()
        .filter(|(key, _)| ANNOTATIONS.contains(&key.as_str()))
        .map(|(key, child)| (key.clone(), child.clone()))
        .collect();
    let branches = types
        .iter()
        .map(|schema_type| branch(&converted, schema_type))
        .collect();
    outer.insert("anyOf".to_owned(), Value::Array(branches));
    Value::Object(outer)
}

fn branch(converted: &Members, schema_type: &Value) -> Value {
    if schema_type == "null" {
        return json!({"type": "null"});
    }
    let mut branch: Members = converted
        .iter()
        .filter(|(key, _)| *key != "type" && !ANNOTATIONS.contains(&key.as_str()))
        .map(|(key, child)| (key.clone(), child.clone()))
        .collect();
    branch.insert("type".to_owned(), schema_type.clone());
    Value::Object(branch)
}
