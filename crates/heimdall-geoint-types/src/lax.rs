//! How pydantic reads a scalar field in lax mode, the mode the Python reference validates in.
//!
//! The reference hands decoded JSON to `validate_python` (FastAPI bodies and the run context both
//! do), so a float field takes `1`, `true` and `"1.5"`, an int field takes `3.0` and `"1_000"`, and a
//! bool field takes `"yes"`. These functions read a [`Value`] the same way; the `de_*` helpers wrap
//! them for `#[serde(deserialize_with = ...)]`. A string field stays strict: pydantic doesn't turn a
//! number into a string. `tests/parity.rs` checks every rule here against `scalars.json`.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Python's `str.strip()` with no argument: Unicode whitespace plus the four ASCII separators
/// (`\x1c`–`\x1f`) that `str.isspace()` also counts.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

/// Underscores between digits, as pydantic allows them in a number string: none at either end and
/// never two in a row. Returns the text without them.
fn without_underscores(text: &str) -> Option<String> {
    if text.starts_with('_') || text.ends_with('_') || text.contains("__") {
        return None;
    }
    Some(text.replace('_', ""))
}

/// A float field (`float`).
pub fn float(value: &Value) -> Result<f64, String> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64().ok_or_else(|| "Input should be a valid number".to_owned()),
        Value::String(s) => {
            let text = without_underscores(py_strip(s)).ok_or_else(float_parsing)?;
            if !text.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(float_parsing());
            }
            text.parse::<f64>().map_err(|_| float_parsing())
        }
        _ => Err("Input should be a valid number".to_owned()),
    }
}

fn float_parsing() -> String {
    "Input should be a valid number, unable to parse string as a number".to_owned()
}

/// An int field (`int`). Python's ints have no bound; this one is an `i64`, which is also where
/// pydantic stops taking a float.
pub fn int(value: &Value) -> Result<i64, String> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            if n.is_u64() {
                return Err("Input should be a valid integer, the number is too large here".to_owned());
            }
            let f = n.as_f64().unwrap_or(f64::NAN);
            float_to_int(f)
        }
        Value::String(s) => {
            let err = || "Input should be a valid integer, unable to parse string as an integer".to_owned();
            let text = without_underscores(py_strip(s)).ok_or_else(err)?;
            let (whole, fraction) = match text.split_once('.') {
                Some((whole, fraction)) => (whole, Some(fraction)),
                None => (text.as_str(), None),
            };
            if let Some(fraction) = fraction
                && (fraction.is_empty() || !fraction.bytes().all(|b| b == b'0'))
            {
                return Err(err());
            }
            let digits = whole.strip_prefix(['+', '-']).unwrap_or(whole);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(err());
            }
            whole.parse::<i64>().map_err(|_| err())
        }
        _ => Err("Input should be a valid integer".to_owned()),
    }
}

fn float_to_int(f: f64) -> Result<i64, String> {
    if !f.is_finite() {
        return Err("Input should be a finite number".to_owned());
    }
    if f.fract() != 0.0 {
        return Err("Input should be a valid integer, got a number with a fractional part".to_owned());
    }
    if !whole_in_i64(f) {
        return Err("Unable to parse input string as an integer, exceeded maximum size".to_owned());
    }
    #[allow(clippy::cast_possible_truncation)] // integral and in range, checked above
    Ok(f as i64)
}

/// Whether pydantic reads the float `f` as an integer: whole and strictly inside i64's range
/// (i64::MAX is not a float, 2^63 is the first float past it, and -2^63 itself is refused too).
pub fn whole_in_i64(f: f64) -> bool {
    f.fract() == 0.0 && f > -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0
}

/// A bool field (`bool`). A number is read as an integer first: 0 and 1 are booleans, another
/// integer is "unable to interpret input", and a float with a fraction or an integer beyond i64
/// is not a boolean at all.
pub fn boolean(value: &Value) -> Result<bool, String> {
    let err = || "Input should be a valid boolean, unable to interpret input".to_owned();
    let not_bool = || "Input should be a valid boolean".to_owned();
    match value {
        Value::Bool(b) => Ok(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(0), _) => Ok(false),
            (Some(1), _) => Ok(true),
            (Some(_), _) => Err(err()),
            (None, Some(f)) if n.is_f64() && (f == 0.0 || f == 1.0) => Ok(f == 1.0),
            (None, Some(f)) if n.is_f64() && whole_in_i64(f) => Err(err()),
            _ => Err(not_bool()),
        },
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
            _ => Err(err()),
        },
        _ => Err("Input should be a valid boolean".to_owned()),
    }
}

/// Pydantic reads a model only from a mapping, while serde's derive also takes a sequence of the
/// fields in order. For each type (derived with `#[serde(remote = "Self")]`, which turns the derive
/// into inherent functions), this implements the traits so that anything but a JSON object is
/// refused before the derived code runs.
macro_rules! object_only {
    (de: $($t:ty),+) => {$(
        impl<'de> serde::Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                use serde::de::Error as _;
                let value = serde_json::Value::deserialize(d)?;
                if !value.is_object() {
                    return Err(D::Error::custom("Input should be an object"));
                }
                <$t>::deserialize(value).map_err(D::Error::custom)
            }
        }
    )+};
    ($($t:ty),+) => {
        $crate::lax::object_only!(de: $($t),+);
        $(
        impl serde::Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                <$t>::serialize(self, s)
            }
        }
        )+
    };
}
pub(crate) use object_only;

// ---------- serde helpers ----------

fn with<'de, D, T>(d: D, read: fn(&Value) -> Result<T, String>) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
{
    read(&Value::deserialize(d)?).map_err(D::Error::custom)
}

fn with_opt<'de, D, T>(d: D, read: fn(&Value) -> Result<T, String>) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Value>::deserialize(d)? {
        None => Ok(None),
        Some(v) => read(&v).map(Some).map_err(D::Error::custom),
    }
}

/// A float field.
pub fn de_f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    with(d, float)
}

/// A `float | None` field.
pub fn de_opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    with_opt(d, float)
}

/// An int field.
pub fn de_i64<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    with(d, int)
}

/// An `int | None` field.
pub fn de_opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    with_opt(d, int)
}

/// An int field with `ge=MIN, le=MAX`.
pub fn de_i64_in<'de, D: Deserializer<'de>, const MIN: i64, const MAX: i64>(d: D) -> Result<i64, D::Error> {
    let v = with(d, int)?;
    if (MIN..=MAX).contains(&v) {
        Ok(v)
    } else {
        Err(D::Error::custom(format!("Input should be between {MIN} and {MAX}")))
    }
}

/// A bool field.
pub fn de_bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    with(d, boolean)
}

/// A `list[float] | None` field.
pub fn de_opt_vec_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<f64>>, D::Error> {
    match Option::<Vec<Value>>::deserialize(d)? {
        None => Ok(None),
        Some(items) => items.iter().map(float).collect::<Result<_, _>>().map(Some).map_err(D::Error::custom),
    }
}

/// A `dict[str, float]` field.
pub fn de_map_f64<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, f64>, D::Error> {
    let map = Map::<String, Value>::deserialize(d)?;
    map.iter()
        .map(|(k, v)| float(v).map(|f| (k.clone(), f)))
        .collect::<Result<_, _>>()
        .map_err(D::Error::custom)
}

/// A required field that may be `None` (`x: str | None` with no default): missing is an error,
/// `null` is `None`.
pub fn nullable<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

/// A string field with `max_length=MAX` (counted in characters, as Python counts).
pub fn de_str_max<'de, D: Deserializer<'de>, const MAX: usize>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    check_len::<D::Error>(&s, 0, MAX)?;
    Ok(s)
}

/// A string field with `min_length=MIN, max_length=MAX`.
pub fn de_str_len<'de, D: Deserializer<'de>, const MIN: usize, const MAX: usize>(
    d: D,
) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    check_len::<D::Error>(&s, MIN, MAX)?;
    Ok(s)
}

/// A `str | None` field with `max_length=MAX`.
pub fn de_opt_str_max<'de, D: Deserializer<'de>, const MAX: usize>(d: D) -> Result<Option<String>, D::Error> {
    let s = Option::<String>::deserialize(d)?;
    if let Some(s) = &s {
        check_len::<D::Error>(s, 0, MAX)?;
    }
    Ok(s)
}

fn check_len<E: serde::de::Error>(s: &str, min: usize, max: usize) -> Result<(), E> {
    let n = s.chars().count();
    if n < min || n > max {
        return Err(E::custom(format!("String should have between {min} and {max} characters")));
    }
    Ok(())
}

/// A list field with `max_length=MAX`.
pub fn de_vec_max<'de, D, T, const MAX: usize>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let v = Vec::<T>::deserialize(d)?;
    if v.len() > MAX {
        return Err(D::Error::custom(format!("List should have at most {MAX} items")));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_read_like_pydantic() {
        assert_eq!(float(&json!("1_000.5")), Ok(1000.5));
        assert!(float(&json!("1__0")).is_err());
        assert_eq!(int(&json!(" +3.00 ")), Ok(3));
        assert!(int(&json!("3.")).is_err());
        assert!(int(&json!(1.5)).is_err());
        assert_eq!(boolean(&json!("YES")), Ok(true));
        assert!(boolean(&json!(2)).is_err());
    }

    /// pydantic reads a number as an integer first; messages checked against pydantic 2.13.
    #[test]
    fn numbers_read_as_pydantic_reads_them() {
        const PARSING: &str = "Input should be a valid boolean, unable to interpret input";
        const NOT_BOOL: &str = "Input should be a valid boolean";
        let msg = |v: Value| boolean(&v).unwrap_err();
        assert_eq!(boolean(&json!(-0.0)), Ok(false));
        assert_eq!(msg(json!(2)), PARSING);
        assert_eq!(msg(json!(2.0)), PARSING);
        assert_eq!(msg(json!(9.2e18)), PARSING);
        assert_eq!(msg(json!(1.5)), NOT_BOOL);
        assert_eq!(msg(json!(9_223_372_036_854_775_808_u64)), NOT_BOOL);
        assert_eq!(msg(json!(-9_223_372_036_854_775_808.0)), NOT_BOOL);
        assert_eq!(int(&json!(-9_223_372_036_854_774_784.0)), Ok(-9_223_372_036_854_774_784));
        assert_eq!(
            int(&json!(-9_223_372_036_854_775_808.0)).unwrap_err(),
            "Unable to parse input string as an integer, exceeded maximum size"
        );
    }
}
