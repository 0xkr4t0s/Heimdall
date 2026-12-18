//! Python's view of JSON values where the reference compares or rounds them.

use serde_json::Value;

/// `a == b` for values Python decoded from JSON: `1 == 1.0 == True`, `0 == False`, lists by
/// element, dicts by key regardless of order.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

/// A bool or number as Python compares it (a bool is the int 0 or 1). Integers past 2^53 are
/// compared as floats here, which Python does exactly; JSON inputs that large don't reach this.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// `round(x, 1)`: to the nearest tenth, halves to even on the exact binary value, as CPython rounds
/// (it rounds the decimal string of the float, which is what formatting with one decimal does).
pub fn round1(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let text = format!("{x:.1}");
    text.parse().unwrap_or(x)
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))`, as a key for de-duplicating inputs.
pub fn canonical(value: &Value) -> String {
    heimdall_http::pyjson::dumps(&sorted(value), heimdall_http::pyjson::Separators::Compact)
        .unwrap_or_default()
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.chars().cmp(b.chars()));
            let mut out = serde_json::Map::new();
            for k in keys {
                out.insert(k.clone(), sorted(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_equality() {
        assert!(py_eq(&json!(1), &json!(1.0)));
        assert!(py_eq(&json!(true), &json!(1)));
        assert!(!py_eq(&json!("1"), &json!(1)));
        assert!(py_eq(&json!({"a": [1, true]}), &json!({"a": [1.0, 1]})));
        assert!(!py_eq(&json!(null), &json!(false)));
    }

    #[test]
    fn rounding_to_a_tenth() {
        assert_eq!(round1(150.25), 150.2);
        assert_eq!(round1(0.05), 0.1);
        assert_eq!(round1(10.0), 10.0);
    }
}
