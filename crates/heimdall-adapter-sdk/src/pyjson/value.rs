//! The values `json.loads` makes, and what Python does with them.

use std::cmp::Ordering;
use std::fmt;
use std::ops::Deref;

use crate::pystr;

/// A Python `str`. A Rust string can't hold a lone surrogate (`"\ud800"`), which Python reads and
/// keeps; such a string reads as U+FFFD in its place ([`PyStr::as_str`], `Deref`), and keeps its
/// code points so that [`dumps`](super::dumps) with `ensure_ascii` writes it back, equality is
/// Python's, and [`PyStr::has_lone_surrogate`] says where the reference would fail to encode it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PyStr {
    text: String,
    /// The code points, kept only when one is a lone surrogate.
    points: Option<Box<[u32]>>,
}

impl PyStr {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), points: None }
    }

    /// A string of code points, lone surrogates among them.
    pub fn from_points(points: &[u32]) -> Self {
        let text = points.iter().map(|&p| char::from_u32(p).unwrap_or('\u{fffd}')).collect();
        let lone = points.iter().any(|&p| char::from_u32(p).is_none());
        Self { text, points: lone.then(|| points.into()) }
    }

    /// The text, with U+FFFD for each lone surrogate.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn into_string(self) -> String {
        self.text
    }

    /// Whether the string holds a lone surrogate: `str.encode()` raises `UnicodeEncodeError` on it.
    pub fn has_lone_surrogate(&self) -> bool {
        self.points.is_some()
    }

    /// The code points, as Python holds them.
    pub fn code_points(&self) -> Vec<u32> {
        match &self.points {
            Some(points) => points.to_vec(),
            None => self.text.chars().map(u32::from).collect(),
        }
    }

    /// Python's `<` on strings: by code point.
    pub fn py_cmp(&self, other: &PyStr) -> Ordering {
        if self.points.is_none() && other.points.is_none() {
            // UTF-8 byte order is code-point order.
            self.text.cmp(&other.text)
        } else {
            self.code_points().cmp(&other.code_points())
        }
    }
}

impl Deref for PyStr {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for PyStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// As its text (U+FFFD for a lone surrogate).
impl serde::Serialize for PyStr {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl From<&str> for PyStr {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for PyStr {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

/// Python's `==`: a string with a lone surrogate equals no Rust string.
impl PartialEq<str> for PyStr {
    fn eq(&self, other: &str) -> bool {
        self.points.is_none() && self.text == other
    }
}

impl PartialEq<&str> for PyStr {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl PartialEq<String> for PyStr {
    fn eq(&self, other: &String) -> bool {
        *self == **other
    }
}

/// A value as `json.loads` makes it.
#[derive(Debug, Clone, PartialEq)]
pub enum PyJson {
    /// `None`.
    Null,
    Bool(bool),
    /// An `int`: its decimal digits with an optional leading `-`, as `str(int)` writes them (never
    /// `-0`).
    Int(String),
    Float(f64),
    Str(PyStr),
    List(Vec<PyJson>),
    /// A `dict`, in insertion order.
    Dict(Vec<(PyStr, PyJson)>),
}

impl PyJson {
    /// A `str` value.
    pub fn str(text: impl Into<String>) -> Self {
        PyJson::Str(PyStr::new(text))
    }

    /// Python's type name, as `TypeError` messages give it.
    pub fn type_name(&self) -> &'static str {
        match self {
            PyJson::Null => "NoneType",
            PyJson::Bool(_) => "bool",
            PyJson::Int(_) => "int",
            PyJson::Float(_) => "float",
            PyJson::Str(_) => "str",
            PyJson::List(_) => "list",
            PyJson::Dict(_) => "dict",
        }
    }

    /// `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            PyJson::Null => false,
            PyJson::Bool(b) => *b,
            PyJson::Int(digits) => digits.trim_start_matches('-').bytes().any(|b| b != b'0'),
            PyJson::Float(f) => *f != 0.0,
            PyJson::Str(s) => !s.text.is_empty(),
            PyJson::List(items) => !items.is_empty(),
            PyJson::Dict(pairs) => !pairs.is_empty(),
        }
    }

    /// `dict.get(key)` on a dict; None on anything else.
    pub fn get(&self, key: &str) -> Option<&PyJson> {
        match self {
            PyJson::Dict(pairs) => pairs.iter().find(|(k, _)| *k == *key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The text of a `str` (U+FFFD for a lone surrogate).
    pub fn as_str(&self) -> Option<&str> {
        match self {
            PyJson::Str(s) => Some(&s.text),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(PyStr, PyJson)]> {
        match self {
            PyJson::Dict(pairs) => Some(pairs),
            _ => None,
        }
    }

    /// `list(value)`: a string's characters, a list's items, a dict's keys; `TypeError` otherwise.
    pub fn iterate(&self) -> Result<Vec<PyJson>, String> {
        match self {
            PyJson::Str(s) => {
                Ok(s.code_points().iter().map(|&p| PyJson::Str(PyStr::from_points(&[p]))).collect())
            }
            PyJson::List(items) => Ok(items.clone()),
            PyJson::Dict(pairs) => Ok(pairs.iter().map(|(k, _)| PyJson::Str(k.clone())).collect()),
            other => Err(format!("'{}' object is not iterable", other.type_name())),
        }
    }

    /// `list(value or [])`: what the reference iterates where a list is expected.
    pub fn iterate_or_empty(&self) -> Result<Vec<PyJson>, String> {
        if self.truthy() { self.iterate() } else { Ok(Vec::new()) }
    }

    /// Whether a string anywhere in the value (a key included) holds a lone surrogate: encoding
    /// what `json.dumps(value, ensure_ascii=False)` writes raises `UnicodeEncodeError` then.
    pub fn has_lone_surrogate(&self) -> bool {
        match self {
            PyJson::Str(s) => s.has_lone_surrogate(),
            PyJson::List(items) => items.iter().any(PyJson::has_lone_surrogate),
            PyJson::Dict(pairs) => {
                pairs.iter().any(|(k, v)| k.has_lone_surrogate() || v.has_lone_surrogate())
            }
            _ => false,
        }
    }

    /// `str(value)`. A lone surrogate reads as U+FFFD.
    pub fn py_str(&self) -> String {
        match self {
            PyJson::Str(s) => s.text.clone(),
            other => other.py_repr(),
        }
    }

    /// `repr(value)`. A lone surrogate reads as U+FFFD (Python writes `'\ud800'`).
    pub fn py_repr(&self) -> String {
        match self {
            PyJson::Null => "None".to_owned(),
            PyJson::Bool(true) => "True".to_owned(),
            PyJson::Bool(false) => "False".to_owned(),
            PyJson::Int(digits) => digits.clone(),
            PyJson::Float(f) => float_repr(*f),
            PyJson::Str(s) => pystr::repr(&s.text),
            PyJson::List(items) => {
                format!("[{}]", items.iter().map(PyJson::py_repr).collect::<Vec<_>>().join(", "))
            }
            PyJson::Dict(pairs) => format!(
                "{{{}}}",
                pairs
                    .iter()
                    .map(|(k, v)| format!("{}: {}", pystr::repr(&k.text), v.py_repr()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// `repr(float)` (and `str(float)`): `nan`, `inf`, `-inf`, else the shortest digits.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        "nan".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        heimdall_core::canonical::py_float_repr(f)
    }
}
