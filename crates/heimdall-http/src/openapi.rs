//! The OpenAPI document as FastAPI writes it, so the document the Rust API serves can be compared
//! with the one Python served (`heimdall-contract`'s `recording/openapi.json`, docs/07). Each domain crate describes
//! its operations; [`finish_document`] then adds what FastAPI adds on its own.

use serde_json::{Map, Value, json};

/// Python's `str.title()`: a letter after a cased letter is lower case, any other letter upper
/// case (title case approximated as upper case with the rest lowered: `ß` → `Ss`).
pub fn py_title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_cased = false;
    for ch in text.chars() {
        let cased = ch.is_uppercase() || ch.is_lowercase();
        if previous_cased {
            out.extend(ch.to_lowercase());
        } else {
            let mut upper = ch.to_uppercase();
            if let Some(first) = upper.next() {
                out.push(first);
                for rest in upper {
                    out.extend(rest.to_lowercase());
                }
            }
        }
        previous_cased = cased;
    }
    out
}

/// The summary FastAPI gives an operation: its id (the route function's name) with underscores as
/// spaces, in title case: `list_jobs` → `List Jobs`.
pub fn summary(operation_id: &str) -> String {
    py_title(&operation_id.replace('_', " "))
}

/// The schema title pydantic gives a parameter or field: `case_id` → `Case Id`,
/// `Last-Event-ID` → `Last-Event-Id`.
pub fn field_title(name: &str) -> String {
    py_title(&name.replace('_', " "))
}

/// The `ValidationError` and `HTTPValidationError` component schemas FastAPI adds.
pub fn validation_error_schemas() -> Map<String, Value> {
    let schemas = json!({
        "HTTPValidationError": {
            "properties": {
                "detail": {"items": {"$ref": "#/components/schemas/ValidationError"}, "title": "Detail", "type": "array"}
            },
            "title": "HTTPValidationError",
            "type": "object"
        },
        "ValidationError": {
            "properties": {
                "ctx": {"title": "Context", "type": "object"},
                "input": {"title": "Input"},
                "loc": {
                    "items": {"anyOf": [{"type": "string"}, {"type": "integer"}]},
                    "title": "Location",
                    "type": "array"
                },
                "msg": {"title": "Message", "type": "string"},
                "type": {"title": "Error Type", "type": "string"}
            },
            "required": ["loc", "msg", "type"],
            "title": "ValidationError",
            "type": "object"
        }
    });
    match schemas {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The `422` response FastAPI adds to an operation that takes parameters or a body.
pub fn validation_error_response() -> Value {
    json!({
        "content": {"application/json": {"schema": {"$ref": "#/components/schemas/HTTPValidationError"}}},
        "description": "Validation Error"
    })
}

const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];

/// Add to a document what FastAPI adds on its own: each operation's `summary` from its
/// `operationId`, each parameter's schema `title` from its name, the `422` response on operations
/// with parameters or a body (unless they declare `422`, `4XX` or `default` themselves), and the
/// validation-error schemas when any operation got that response. What is already set is kept.
pub fn finish_document(doc: &mut Value) {
    let mut any_422 = false;
    if let Some(paths) = doc.get_mut("paths").and_then(Value::as_object_mut) {
        for item in paths.values_mut() {
            let Some(item) = item.as_object_mut() else { continue };
            for method in METHODS {
                let Some(op) = item.get_mut(method).and_then(Value::as_object_mut) else { continue };
                finish_operation(op, &mut any_422);
            }
        }
    }
    if any_422 && let Some(root) = doc.as_object_mut() {
        let components = root.entry("components").or_insert_with(|| json!({}));
        if let Some(components) = components.as_object_mut() {
            let schemas = components.entry("schemas").or_insert_with(|| json!({}));
            if let Some(schemas) = schemas.as_object_mut() {
                for (name, schema) in validation_error_schemas() {
                    schemas.entry(name).or_insert(schema);
                }
            }
        }
    }
}

fn finish_operation(op: &mut Map<String, Value>, any_422: &mut bool) {
    if !op.contains_key("summary")
        && let Some(id) = op.get("operationId").and_then(Value::as_str)
    {
        let summary = summary(id);
        op.insert("summary".to_owned(), Value::String(summary));
    }
    let mut has_params = false;
    if let Some(params) = op.get_mut("parameters").and_then(Value::as_array_mut) {
        for param in params.iter_mut() {
            has_params = true;
            let name = param.get("name").and_then(Value::as_str).map(field_title);
            if let (Some(title), Some(schema)) =
                (name, param.get_mut("schema").and_then(Value::as_object_mut))
            {
                schema.entry("title").or_insert(Value::String(title));
            }
        }
    }
    let has_body = op.contains_key("requestBody");
    if has_params || has_body {
        let responses = op.entry("responses").or_insert_with(|| json!({}));
        if let Some(responses) = responses.as_object_mut()
            && !["422", "4XX", "default"].iter().any(|k| responses.contains_key(*k))
        {
            responses.insert("422".to_owned(), validation_error_response());
            *any_422 = true;
        }
    }
}
