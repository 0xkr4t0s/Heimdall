//! The Anthropic SDK's `transform_schema` (anthropic 1.13.0, `lib/_parse/_transform.py`): how the
//! Python SDK rewrites a pydantic JSON schema into what the API's structured output accepts before
//! it sends it. Keywords the API doesn't take are moved into the description, so the model may
//! still follow them.
//!
//! A `serde_json::Value` keeps its keys sorted, so the keywords moved into a description are listed
//! in alphabetical order, where Python lists them in the order pydantic wrote them.

use serde_json::{Map, Value};

use crate::pystr::py_str_json;

const STRING_FORMATS: [&str; 10] =
    ["date-time", "time", "date", "duration", "email", "hostname", "uri", "ipv4", "ipv6", "uuid"];

/// A schema the transform can't take; Python raises (`ValueError` and others) and the call fails.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SchemaError(pub String);

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python's `value == n` for a JSON value read by `json.loads` (`True == 1`, `1.0 == 1`).
fn py_eq_int(v: &Value, n: i64) -> bool {
    match v {
        Value::Bool(b) => i64::from(*b) == n,
        Value::Number(x) => x.as_i64().map_or_else(|| x.as_f64() == Some(n as f64), |i| i == n),
        _ => false,
    }
}

fn object(value: &Value) -> Result<Map<String, Value>, SchemaError> {
    match value {
        Value::Object(map) => Ok(map.clone()),
        other => Err(SchemaError(format!("a schema must be an object, not {}", py_str_json(other)))),
    }
}

/// Whether an object somewhere in the schema takes fields the schema doesn't name: it says so
/// (`additionalProperties`), or it declares no fields at all, such as a GeoJSON polygon.
/// [`transform_schema`] closes such an object, as strict output needs, and then nothing but `{}` fits it.
pub fn open_ended(schema: &Value) -> bool {
    match schema {
        Value::Object(o) => {
            let open = match o.get("additionalProperties") {
                Some(Value::Bool(open)) => *open,
                Some(rest) => rest.is_object(),
                None => !o.contains_key("properties"),
            };
            (open && o.get("type").and_then(Value::as_str) == Some("object")) || o.values().any(open_ended)
        }
        Value::Array(items) => items.iter().any(open_ended),
        _ => false,
    }
}

/// The schema as the SDK sends it under `output_config.format.schema`.
pub fn transform_schema(json_schema: &Value) -> Result<Value, SchemaError> {
    let mut schema = object(json_schema)?;
    let mut strict = Map::new();
    // Keys Python pops and puts back, which go to the end of the leftovers.
    let mut put_back: Vec<(String, Value)> = Vec::new();

    if let Some(defs) = schema.remove("$defs") {
        let defs = object(&defs)?;
        let mut strict_defs = Map::new();
        for (name, def) in &defs {
            strict_defs.insert(name.clone(), transform_schema(def)?);
        }
        strict.insert("$defs".to_owned(), Value::Object(strict_defs));
    }

    if let Some(reference) = schema.remove("$ref")
        && !reference.is_null()
    {
        strict.insert("$ref".to_owned(), reference);
        return Ok(Value::Object(strict));
    }

    let type_ = schema.remove("type").filter(|t| !t.is_null());
    let any_of = schema.remove("anyOf");
    let one_of = schema.remove("oneOf");
    let all_of = schema.remove("allOf");

    let variants = |list: &Vec<Value>| -> Result<Vec<Value>, SchemaError> {
        list.iter().map(transform_schema).collect()
    };
    if let Some(Value::Array(list)) = &any_of {
        strict.insert("anyOf".to_owned(), Value::Array(variants(list)?));
    } else if let Some(Value::Array(list)) = &one_of {
        strict.insert("anyOf".to_owned(), Value::Array(variants(list)?));
    } else if let Some(Value::Array(list)) = &all_of {
        strict.insert("allOf".to_owned(), Value::Array(variants(list)?));
    } else {
        match &type_ {
            None => {
                return Err(SchemaError(
                    "Schema must have a 'type', 'anyOf', 'oneOf', or 'allOf' field.".to_owned(),
                ));
            }
            Some(t) => {
                strict.insert("type".to_owned(), t.clone());
            }
        }
    }

    if let Some(Value::Array(values)) = schema.remove("enum") {
        strict.insert("enum".to_owned(), Value::Array(values));
    }
    if let Some(description) = schema.remove("description").filter(|d| !d.is_null()) {
        strict.insert("description".to_owned(), description);
    }
    if let Some(title) = schema.remove("title").filter(|t| !t.is_null()) {
        strict.insert("title".to_owned(), title);
    }

    match type_.as_ref().and_then(Value::as_str) {
        Some("object") => {
            let properties = match schema.remove("properties") {
                None => Map::new(),
                Some(p) => object(&p)?,
            };
            let mut strict_properties = Map::new();
            for (key, prop) in &properties {
                strict_properties.insert(key.clone(), transform_schema(prop)?);
            }
            strict.insert("properties".to_owned(), Value::Object(strict_properties));
            schema.remove("additionalProperties");
            strict.insert("additionalProperties".to_owned(), Value::Bool(false));
            if let Some(required) = schema.remove("required").filter(|r| !r.is_null()) {
                strict.insert("required".to_owned(), required);
            }
        }
        Some("string") => {
            if let Some(format) = schema.remove("format") {
                if format.as_str().is_some_and(|f| STRING_FORMATS.contains(&f)) {
                    strict.insert("format".to_owned(), format);
                } else if truthy(&format) {
                    // Put back, so it goes into the description with the other leftovers.
                    put_back.push(("format".to_owned(), format));
                }
            }
        }
        Some("array") => {
            if let Some(items) = schema.remove("items").filter(|i| !i.is_null()) {
                strict.insert("items".to_owned(), transform_schema(&items)?);
            }
            if let Some(min_items) = schema.remove("minItems") {
                // `min_items is not None and min_items == 0 or min_items == 1`
                if (!min_items.is_null() && py_eq_int(&min_items, 0)) || py_eq_int(&min_items, 1) {
                    strict.insert("minItems".to_owned(), min_items);
                } else if !min_items.is_null() {
                    put_back.push(("minItems".to_owned(), min_items));
                }
            }
        }
        Some("boolean" | "integer" | "number" | "null") | None
            if type_.as_ref().is_none_or(Value::is_string) => {}
        _ => {
            return Err(SchemaError(format!(
                "unsupported schema type {}",
                type_.as_ref().map_or_else(String::new, py_str_json)
            )));
        }
    }

    if !schema.is_empty() || !put_back.is_empty() {
        let extras: Vec<String> = schema
            .iter()
            .chain(put_back.iter().map(|(k, v)| (k, v)))
            .map(|(k, v)| format!("{k}: {}", py_str_json(v)))
            .collect();
        let tail = format!("{{{}}}", extras.join(", "));
        let description = match strict.get("description") {
            None => tail,
            Some(Value::String(d)) => format!("{d}\n\n{tail}"),
            Some(_) => return Err(SchemaError("a schema's description must be text".to_owned())),
        };
        strict.insert("description".to_owned(), Value::String(description));
    }
    Ok(Value::Object(strict))
}
