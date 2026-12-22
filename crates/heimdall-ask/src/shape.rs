//! What goes to the model and comes back from it, as JSON: labels in place of hashes, and results cut to
//! what fits a turn.

use heimdall_adapter_sdk::picture_label;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::tools::ToolError;

/// The most characters of a result that the model is given.
pub const MOST: usize = 20_000;
const TEXT: usize = 2_000;

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The start of a hash that a label names.
fn label_start(text: &str) -> Option<&str> {
    let start = text.strip_prefix("P-")?;
    (start.len() == 8 && start.bytes().all(|b| b.is_ascii_hexdigit())).then_some(start)
}

/// `value` with every text put through `change`; the names of fields stay.
fn map_texts(value: Value, change: &mut dyn FnMut(String) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(change(text)),
        Value::Array(items) => items.into_iter().map(|v| map_texts(v, change)).collect(),
        Value::Object(fields) => {
            Value::Object(fields.into_iter().map(|(k, v)| (k, map_texts(v, change))).collect())
        }
        other => other,
    }
}

/// Every text in `value`, wherever it stands.
pub fn texts<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|v| texts(v, out)),
        Value::Object(fields) => fields.values().for_each(|v| texts(v, out)),
        _ => {}
    }
}

/// Without null characters, which neither Postgres nor a search takes.
pub fn clean(value: Value) -> Value {
    map_texts(value, &mut |text| if text.contains('\0') { text.replace('\0', "") } else { text })
}

/// Files by their labels: a model copies a 64-digit hash badly.
pub fn labelled(value: Value) -> Value {
    map_texts(value, &mut |text| if is_sha256(&text) { picture_label(&text) } else { text })
}

/// Labels in what the model asks for, back to the hashes of files in `scope`.
pub async fn unlabelled(conn: &mut PgConnection, scope: &[String], value: Value) -> Result<Value, ToolError> {
    let mut found = Vec::new();
    texts(&value, &mut found);
    let labels: Vec<String> =
        found.into_iter().filter(|t| label_start(t).is_some()).map(str::to_owned).collect();
    let mut value = value;
    for label in labels {
        let start = label_start(&label).unwrap_or_default().to_lowercase();
        let mut hashes = sqlx::query_scalar!(
            "SELECT DISTINCT sha256 FROM evidence.item
             WHERE sha256 >= $1 AND sha256 < $1 || 'g' AND case_id = ANY($2) AND deleted_at IS NULL LIMIT 2",
            start,
            scope
        )
        .fetch_all(&mut *conn)
        .await?;
        let hash = match (hashes.pop(), hashes.pop()) {
            (Some(hash), None) => hash,
            (Some(_), Some(_)) => {
                return Err(ToolError::refused(format!("{label} fits more than one file; it can't be used")));
            }
            _ => return Err(ToolError::refused(format!("there is no file {label}"))),
        };
        value = map_texts(value, &mut |text| if text == label { hash.clone() } else { text });
    }
    Ok(value)
}

/// `text` cut to `most` characters.
pub fn clip(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Whether `value` can go to the model as it is.
pub fn fits(value: &Value) -> bool {
    value.to_string().chars().count() <= MOST
}

/// `value` with its lists cut until it fits a turn. A list that was cut ends with how many are left out.
pub fn fitted(value: Value) -> Value {
    for most in [500, 100, 50, 25, 12, 6, 3, 1] {
        let cut = cut(&value, most);
        if fits(&cut) {
            return cut;
        }
    }
    json!({"too_large": "the result is too large to show; ask for less"})
}

fn cut(value: &Value, most: usize) -> Value {
    match value {
        Value::String(text) => Value::String(clip(text, TEXT)),
        Value::Array(items) => {
            let mut kept: Vec<Value> = items.iter().take(most).map(|v| cut(v, most)).collect();
            if items.len() > most {
                kept.push(json!({"left_out": items.len() - most}));
            }
            Value::Array(kept)
        }
        Value::Object(fields) => {
            Value::Object(fields.iter().map(|(k, v)| (k.clone(), cut(v, most))).collect::<Map<_, _>>())
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_that_is_too_long_says_what_is_left_out() {
        let small = json!({"items": [1, 2, 3], "text": "a"});
        assert_eq!(fitted(small.clone()), small);
        let long: Vec<Value> = (0..400).map(|n| json!({"n": n, "text": "x".repeat(300)})).collect();
        let out = fitted(json!({"total": 400, "items": long}));
        assert!(fits(&out));
        let items = out["items"].as_array().unwrap();
        assert_eq!((items.len(), &items[50]), (51, &json!({"left_out": 350})));
        assert_eq!(out["total"], 400);
        let wide: Map<String, Value> = (0..5000).map(|n| (format!("field{n}"), json!("x"))).collect();
        assert!(fitted(Value::Object(wide))["too_large"].is_string());
    }

    #[test]
    fn hashes_go_out_as_labels_and_null_characters_not_at_all() {
        let sha = "ab12cd34".repeat(8);
        assert_eq!(labelled(json!({"a": [sha, "ab12"]})), json!({"a": ["P-ab12cd34", "ab12"]}));
        assert_eq!(clean(json!({"a": "x\0y"})), json!({"a": "xy"}));
        assert_eq!((label_start("P-ab12cd34"), label_start("P-xyz")), (Some("ab12cd34"), None));
        assert_eq!(clip("héllo", 2), "hé…");
    }
}
