//! Reads settings out of a tree of environment strings the way the Python settings did: the target
//! type decides how a string is read. `"20"` is a number for a number field, `"yes"` a bool for a
//! bool field, and a JSON object or list for a map, struct or list field. Values already parsed from
//! JSON are read the same way, so `{"rate": "3"}` and `{"rate": 3}` agree.
//!
//! An error names the path of the field and what was expected. It never repeats the value, which
//! may be a secret.

use std::fmt;

use serde::de::value::StrDeserializer;
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LenientError {
    /// Field path from the root, e.g. `["ai", "prices", "some-model", "input"]`.
    pub(crate) path: Vec<String>,
    pub(crate) message: String,
}

impl LenientError {
    fn new(message: impl Into<String>) -> Self {
        Self { path: Vec::new(), message: message.into() }
    }

    fn at(mut self, segment: impl Into<String>) -> Self {
        self.path.insert(0, segment.into());
        self
    }
}

impl fmt::Display for LenientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.join("."), self.message)
    }
}

impl std::error::Error for LenientError {}

impl de::Error for LenientError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }

    // serde's default messages repeat the value they got; these don't.
    fn invalid_type(_unexpected: de::Unexpected<'_>, expected: &dyn de::Expected) -> Self {
        Self::new(format!("expected {expected}"))
    }

    fn invalid_value(_unexpected: de::Unexpected<'_>, expected: &dyn de::Expected) -> Self {
        Self::new(format!("expected {expected}"))
    }

    fn unknown_variant(_variant: &str, expected: &'static [&'static str]) -> Self {
        Self::new(format!("expected one of {}", expected.join(", ")))
    }
}

pub(crate) struct Lenient<'a>(pub(crate) &'a Value);

/// Python's `int()` and `float()` take surrounding spaces and single underscores between digits.
fn number_text(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('_') || text.ends_with('_') || text.contains("__") {
        return None;
    }
    Some(text.replace('_', ""))
}

fn whole_number(value: &Value) -> Result<i128, LenientError> {
    let expected = || LenientError::new("expected a whole number");
    match value {
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                Ok(i128::from(int))
            } else if let Some(int) = number.as_u64() {
                Ok(i128::from(int))
            } else {
                match number.as_f64() {
                    // A float is a whole number when nothing follows the point, as in 18.0.
                    Some(float) if float.fract() == 0.0 && float.abs() < 1e18 => Ok(float as i128),
                    _ => Err(expected()),
                }
            }
        }
        Value::String(text) => {
            let text = number_text(text).ok_or_else(expected)?;
            let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
            let fraction_is_zero = fraction.bytes().all(|b| b == b'0');
            let has_point = text.contains('.');
            if !fraction_is_zero || (has_point && fraction.is_empty()) {
                return Err(expected());
            }
            whole.parse::<i128>().map_err(|_| expected())
        }
        _ => Err(expected()),
    }
}

fn float(value: &Value) -> Result<f64, LenientError> {
    let expected = || LenientError::new("expected a number");
    match value {
        Value::Number(number) => number.as_f64().ok_or_else(expected),
        Value::String(text) => number_text(text).and_then(|t| t.parse::<f64>().ok()).ok_or_else(expected),
        _ => Err(expected()),
    }
}

fn boolean(value: &Value) -> Result<bool, LenientError> {
    let expected = || LenientError::new("expected true or false (also 1/0, yes/no, on/off, t/f, y/n)");
    match value {
        Value::Bool(flag) => Ok(*flag),
        Value::Number(number) => match number.as_f64() {
            Some(0.0) => Ok(false),
            Some(1.0) => Ok(true),
            _ => Err(expected()),
        },
        Value::String(text) => match text.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "yes" | "y" | "on" => Ok(true),
            "0" | "false" | "f" | "no" | "n" | "off" => Ok(false),
            _ => Err(expected()),
        },
        _ => Err(expected()),
    }
}

/// A JSON object or list written as a string, e.g. `HEIMDALL_AI__PRICES='{"m": {...}}'`.
fn json_text(text: &str, what: &str) -> Result<Value, LenientError> {
    serde_json::from_str(text).map_err(|_| LenientError::new(format!("expected {what} as JSON")))
}

macro_rules! whole_numbers {
    ($($method:ident => $visit:ident, $ty:ty;)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            let number = whole_number(self.0)?;
            let number = <$ty>::try_from(number).map_err(|_| {
                LenientError::new(format!("expected a whole number from {} to {}", <$ty>::MIN, <$ty>::MAX))
            })?;
            visitor.$visit(number)
        }
    )*};
}

impl<'de> Deserializer<'de> for Lenient<'_> {
    type Error = LenientError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
            Value::Bool(flag) => visitor.visit_bool(*flag),
            Value::Number(number) => {
                if let Some(int) = number.as_i64() {
                    visitor.visit_i64(int)
                } else if let Some(int) = number.as_u64() {
                    visitor.visit_u64(int)
                } else {
                    visitor.visit_f64(float(self.0)?)
                }
            }
            Value::String(text) => visitor.visit_str(text),
            Value::Array(items) => visitor.visit_seq(Items { items: items.iter(), index: 0 }),
            Value::Object(map) => visitor.visit_map(Entries { entries: map.iter(), current: None }),
        }
    }

    whole_numbers! {
        deserialize_i8 => visit_i8, i8;
        deserialize_i16 => visit_i16, i16;
        deserialize_i32 => visit_i32, i32;
        deserialize_i64 => visit_i64, i64;
        deserialize_u8 => visit_u8, u8;
        deserialize_u16 => visit_u16, u16;
        deserialize_u32 => visit_u32, u32;
        deserialize_u64 => visit_u64, u64;
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_bool(boolean(self.0)?)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_f64(float(self.0)?)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_f64(float(self.0)?)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::String(text) => visitor.visit_str(text),
            _ => Err(LenientError::new("expected text")),
        }
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_any(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_any(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
            _ => Err(LenientError::new("expected nothing")),
        }
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Array(items) => visitor.visit_seq(Items { items: items.iter(), index: 0 }),
            Value::String(text) => match json_text(text, "a list")? {
                Value::Array(items) => visitor.visit_seq(Items { items: items.iter(), index: 0 }),
                _ => Err(LenientError::new("expected a list as JSON")),
            },
            _ => Err(LenientError::new("expected a list")),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Object(map) => visitor.visit_map(Entries { entries: map.iter(), current: None }),
            Value::String(text) => match json_text(text, "an object")? {
                Value::Object(map) => visitor.visit_map(Entries { entries: map.iter(), current: None }),
                _ => Err(LenientError::new("expected an object as JSON")),
            },
            _ => Err(LenientError::new("expected an object")),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::String(text) => {
                let variant: StrDeserializer<'_, LenientError> = StrDeserializer::new(text);
                visitor.visit_enum(variant)
            }
            _ => Err(LenientError::new("expected text")),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }
}

struct Items<'a> {
    items: std::slice::Iter<'a, Value>,
    index: usize,
}

impl<'de> SeqAccess<'de> for Items<'_> {
    type Error = LenientError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        let Some(item) = self.items.next() else { return Ok(None) };
        let index = self.index;
        self.index += 1;
        seed.deserialize(Lenient(item)).map(Some).map_err(|err| err.at(index.to_string()))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

struct Entries<'a> {
    entries: serde_json::map::Iter<'a>,
    current: Option<(&'a String, &'a Value)>,
}

impl<'de> MapAccess<'de> for Entries<'_> {
    type Error = LenientError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error> {
        let Some((key, value)) = self.entries.next() else { return Ok(None) };
        self.current = Some((key, value));
        let name: StrDeserializer<'_, LenientError> = StrDeserializer::new(key);
        seed.deserialize(name).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Self::Error> {
        let Some((key, value)) = self.current.take() else {
            return Err(LenientError::new("a value was asked for before its key"));
        };
        seed.deserialize(Lenient(value)).map_err(|err| err.at(key.clone()))
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "lowercase")]
    enum Colour {
        Red,
        Blue,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct Sample {
        count: u8,
        ratio: f64,
        on: bool,
        colour: Colour,
        names: Vec<String>,
        inner: Option<Box<Sample>>,
    }

    fn read(value: Value) -> Result<Sample, LenientError> {
        Sample::deserialize(Lenient(&value))
    }

    #[test]
    fn strings_are_read_by_the_type_of_the_field() {
        let sample = read(json!({
            "count": " 1_0 ", "ratio": "2", "on": "Yes", "colour": "blue", "names": "[\"a\", \"b\"]",
            "inner": "{\"count\": 3.0, \"ratio\": 1, \"on\": 0, \"colour\": \"red\", \"names\": [], \"inner\": null}"
        }))
        .unwrap();
        assert_eq!(sample.count, 10);
        assert_eq!(sample.ratio, 2.0);
        assert!(sample.on);
        assert_eq!(sample.colour, Colour::Blue);
        assert_eq!(sample.names, ["a", "b"]);
        let inner = sample.inner.unwrap();
        assert_eq!((inner.count, inner.on, &inner.colour), (3, false, &Colour::Red));
    }

    #[test]
    fn an_error_names_the_field_and_never_the_value() {
        let base = json!({"count": 1, "ratio": 1, "on": true, "colour": "red", "names": [], "inner": null});
        let mut inner = base.clone();
        inner["count"] = json!("hunter2");
        let mut outer = base.clone();
        outer["inner"] = inner;
        let err = read(outer).unwrap_err();
        assert_eq!(err.path, ["inner", "count"]);
        assert!(!err.to_string().contains("hunter2"));

        for (field, bad) in [
            ("count", json!(256)),
            ("count", json!("7.5")),
            ("count", json!("7.")),
            ("count", json!("")),
            ("count", json!(-1)),
            ("ratio", json!("fast")),
            ("on", json!("maybe-hunter2")),
            ("colour", json!("hunter2")),
            ("colour", json!("Red")),
            ("names", json!("hunter2,b")),
            ("names", json!("{\"hunter2\": 1}")),
            ("names", json!([1])),
        ] {
            let mut value = base.clone();
            value[field] = bad;
            let err = read(value).unwrap_err();
            assert_eq!(err.path[0], field);
            assert!(!err.to_string().contains("hunter2"), "{err}");
        }
    }
}
