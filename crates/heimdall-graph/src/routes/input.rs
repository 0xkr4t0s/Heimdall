//! Request bodies and query values read as the Python routes' pydantic models read them.
//!
//! A body is read twice: [`RawBody`] gives FastAPI's answers for a body that is missing, not JSON
//! or not parseable, then the text is read again into [`Tree`], which keeps an object's keys in
//! the order they were sent (a property's order decides which statement comes first). Each model is
//! then checked field by field, in the model's field order, with pydantic's locations and messages,
//! every error reported as pydantic reports them.

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use heimdall_http::body::{NOT_AN_OBJECT, RawBody, lax};
use heimdall_http::params::{FIELD_REQUIRED, INT_PARSING, PyInt, StrRule, Validator, parse_int};
use heimdall_http::problem::LocPart;
use heimdall_http::{Problem, pyjson};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};
use speedate::{
    Date, DateConfig, DateTime, DateTimeConfig, MicrosecondsPrecisionOverflowBehavior, TimeConfig,
};
use strum::EnumMessage;
use time::{Month, OffsetDateTime, PrimitiveDateTime, UtcOffset};

use crate::decisions::{Action, Choice, MAX_CHOICES};

const STRING: &str = "Input should be a valid string";
const LIST: &str = "Input should be a valid list";
const DICT: &str = "Input should be a valid dictionary";

/// A parsed JSON document whose objects keep their keys in the order sent. A key sent twice keeps
/// its first place and its last value, as a Python dict does.
#[derive(Debug, Clone, PartialEq)]
pub enum Tree {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Tree>),
    Object(Vec<(String, Tree)>),
}

impl Tree {
    /// The same document as a `serde_json::Value` (key order lost), for the lax readers.
    fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Number(n) => Value::Number(n.clone()),
            Self::String(s) => Value::String(s.clone()),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(pairs) => {
                Value::Object(pairs.iter().map(|(k, v)| (k.clone(), v.to_value())).collect())
            }
        }
    }
}

impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(TreeVisitor)
    }
}

struct TreeVisitor;

impl<'de> Visitor<'de> for TreeVisitor {
    type Value = Tree;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Tree, E> {
        Ok(Tree::Null)
    }

    fn visit_bool<E>(self, v: bool) -> Result<Tree, E> {
        Ok(Tree::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Tree, E> {
        Ok(Tree::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Tree, E> {
        Ok(Tree::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Tree, E> {
        Ok(Number::from_f64(v).map_or(Tree::Null, Tree::Number))
    }

    fn visit_str<E>(self, v: &str) -> Result<Tree, E> {
        Ok(Tree::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Tree, E> {
        Ok(Tree::String(v))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Tree, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Tree::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Tree, A::Error> {
        let mut pairs: Vec<(String, Tree)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Tree>()? {
            match pairs.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => pairs.push((key, value)),
            }
        }
        Ok(Tree::Object(pairs))
    }
}

/// A request body: what [`RawBody`] made of it, and the ordered document when it is JSON.
#[derive(Debug, Clone)]
pub struct Body {
    raw: RawBody,
    tree: Option<Tree>,
}

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = Problem;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let headers = req.headers().clone();
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| Problem::new(400, "There was an error parsing the body"))?;
        let raw = RawBody::read(&headers, &bytes)?;
        let tree = match raw {
            RawBody::Json(_) => {
                pyjson::decode_text(&bytes).and_then(|text| serde_json::from_str::<Tree>(&text).ok())
            }
            _ => None,
        };
        Ok(Self { raw, tree })
    }
}

impl Body {
    /// A body of JSON text, for tests.
    pub fn json(text: &str) -> Result<Self, Problem> {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        );
        let raw = RawBody::read(&headers, text.as_bytes())?;
        let tree = serde_json::from_str::<Tree>(text).ok();
        Ok(Self { raw, tree })
    }

    /// The body's fields, or `None` with pydantic's error for a body that isn't an object.
    fn fields(&self, v: &mut Validator) -> Option<Fields<'_>> {
        match (&self.raw, &self.tree) {
            (RawBody::Missing | RawBody::Json(Value::Null), _) => {
                v.error(vec![LocPart::from("body")], FIELD_REQUIRED);
                None
            }
            (_, Some(Tree::Object(pairs))) => Some(Fields(pairs)),
            _ => {
                v.error(vec![LocPart::from("body")], NOT_AN_OBJECT);
                None
            }
        }
    }
}

struct Fields<'a>(&'a [(String, Tree)]);

impl Fields<'_> {
    fn get(&self, name: &str) -> Option<&Tree> {
        self.0.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }
}

fn loc(parts: &[LocPart]) -> Vec<LocPart> {
    parts.to_vec()
}

fn key(name: &str) -> LocPart {
    LocPart::from(name)
}

/// A `str` field with an optional `max_length`.
fn string(v: &mut Validator, at: &[LocPart], value: &Tree, max_length: Option<usize>) -> Option<String> {
    let Tree::String(s) = value else {
        v.error(loc(at), STRING);
        return None;
    };
    if let Some(n) = max_length
        && let Err(msg) = StrRule::any().max_length(n).check(s)
    {
        v.error(loc(at), msg);
        return None;
    }
    Some(s.clone())
}

/// An `int` field, read in pydantic's lax mode (`"7"`, `7.0` and `true` are 7, 7 and 1).
fn int(v: &mut Validator, at: &[LocPart], value: &Tree) -> Option<i64> {
    match lax::int(value.to_value()) {
        Ok(i) => Some(i),
        Err(err) => {
            v.error(loc(at), err.to_string());
            None
        }
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "item" } else { "items" }
}

/// A `list[...]` field with optional length bounds. A list longer than its bound is refused as a
/// whole before its items are read, as pydantic does; a short one after.
fn list<T>(
    v: &mut Validator,
    at: &[LocPart],
    value: &Tree,
    (min, max): (Option<usize>, Option<usize>),
    mut item: impl FnMut(&mut Validator, &[LocPart], &Tree) -> Option<T>,
) -> Option<Vec<T>> {
    let Tree::Array(items) = value else {
        v.error(loc(at), LIST);
        return None;
    };
    if let Some(n) = max
        && items.len() > n
    {
        v.error(
            loc(at),
            format!("List should have at most {n} {} after validation, not {}", plural(n), items.len()),
        );
        return None;
    }
    let before = v.errors().len();
    let mut out = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let mut here = loc(at);
        here.push(LocPart::from(i));
        if let Some(x) = item(v, &here, it) {
            out.push(x);
        }
    }
    if v.errors().len() != before {
        return None;
    }
    if let Some(n) = min
        && out.len() < n
    {
        v.error(
            loc(at),
            format!("List should have at least {n} {} after validation, not {}", plural(n), out.len()),
        );
        return None;
    }
    Some(out)
}

/// `dict[str, list[str]]` with a length bound on each value (the routes' `Properties`).
fn properties(v: &mut Validator, at: &[LocPart], value: &Tree) -> Option<Vec<(String, Vec<String>)>> {
    let Tree::Object(pairs) = value else {
        v.error(loc(at), DICT);
        return None;
    };
    let before = v.errors().len();
    let mut out = Vec::with_capacity(pairs.len());
    for (k, item) in pairs {
        let mut here = loc(at);
        here.push(key(k));
        if let Some(values) = list(v, &here, item, (None, None), |v, at, x| string(v, at, x, Some(100_000))) {
            out.push((k.clone(), values));
        }
    }
    (v.errors().len() == before).then_some(out)
}

/// `dict[int, str]`: keys read as pydantic reads an int from a string; two keys that read as the
/// same number are one entry (first place, last value).
fn int_keyed(v: &mut Validator, at: &[LocPart], value: &Tree) -> Option<Vec<(i64, String)>> {
    let Tree::Object(pairs) = value else {
        v.error(loc(at), DICT);
        return None;
    };
    let before = v.errors().len();
    let mut out: Vec<(i64, String)> = Vec::with_capacity(pairs.len());
    for (k, item) in pairs {
        let mut here = loc(at);
        here.push(key(k));
        let id = match parse_int(k) {
            Some(PyInt::Fits(i)) => Some(i),
            _ => {
                let mut at_key = here.clone();
                at_key.push(key("[key]"));
                v.error(at_key, INT_PARSING);
                None
            }
        };
        let text = string(v, &here, item, None);
        if let (Some(id), Some(text)) = (id, text) {
            match out.iter_mut().find(|(i, _)| *i == id) {
                Some(slot) => slot.1 = text,
                None => out.push((id, text)),
            }
        }
    }
    (v.errors().len() == before).then_some(out)
}

/// A required field: `Field required` when it is absent.
fn required<'t>(v: &mut Validator, fields: &'t Fields<'_>, name: &str) -> Option<&'t Tree> {
    let found = fields.get(name);
    if found.is_none() {
        v.error(vec![key("body"), key(name)], FIELD_REQUIRED);
    }
    found
}

/// `EntityIn`: an entity typed by the operator.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityIn {
    pub schema: String,
    pub properties: Vec<(String, Vec<String>)>,
}

/// `EntityPatch`: statements to add and to retract.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityPatch {
    pub add: Vec<(String, Vec<String>)>,
    pub retract: Vec<i64>,
}

/// `MergeIn`.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeIn {
    pub keep: String,
    pub merge: Vec<String>,
}

/// `SplitIn`.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitIn {
    pub statement_ids: Vec<i64>,
}

/// `AcceptIn`.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptIn {
    pub statement_ids: Option<Vec<i64>>,
    pub edits: Vec<(i64, String)>,
}

impl EntityIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let schema = required(v, &fields, "schema")
            .and_then(|t| string(v, &[key("body"), key("schema")], t, Some(80)));
        let properties = required(v, &fields, "properties")
            .and_then(|t| properties(v, &[key("body"), key("properties")], t));
        Some(Self { schema: schema?, properties: properties? })
    }
}

impl EntityPatch {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let add = match fields.get("add") {
            Some(t) => properties(v, &[key("body"), key("add")], t),
            None => Some(Vec::new()),
        };
        let retract = match fields.get("retract") {
            Some(t) => list(v, &[key("body"), key("retract")], t, (None, Some(500)), int),
            None => Some(Vec::new()),
        };
        Some(Self { add: add?, retract: retract? })
    }
}

impl MergeIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let keep =
            required(v, &fields, "keep").and_then(|t| string(v, &[key("body"), key("keep")], t, Some(80)));
        let merge = required(v, &fields, "merge").and_then(|t| {
            list(v, &[key("body"), key("merge")], t, (Some(1), Some(50)), |v, at, x| {
                string(v, at, x, Some(80))
            })
        });
        Some(Self { keep: keep?, merge: merge? })
    }
}

impl SplitIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let ids = required(v, &fields, "statement_ids")
            .and_then(|t| list(v, &[key("body"), key("statement_ids")], t, (Some(1), Some(500)), int));
        Some(Self { statement_ids: ids? })
    }
}

impl AcceptIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let statement_ids = match fields.get("statement_ids") {
            None | Some(Tree::Null) => Some(None),
            Some(t) => list(v, &[key("body"), key("statement_ids")], t, (None, Some(500)), int).map(Some),
        };
        let edits = match fields.get("edits") {
            Some(t) => int_keyed(v, &[key("body"), key("edits")], t),
            None => Some(Vec::new()),
        };
        Some(Self { statement_ids: statement_ids?, edits: edits? })
    }
}

/// The body of a decision on proposals (UI-014).
#[derive(Debug, Clone, PartialEq)]
pub struct DecideIn {
    pub action: Action,
    pub proposals: Vec<Choice>,
}

impl DecideIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let at = [key("body"), key("action")];
        let action = required(v, &fields, "action").and_then(|t| string(v, &at, t, None)).and_then(|name| {
            let action = Action::from_name(&name);
            if action.is_none() {
                v.error(loc(&at), "Input should be 'accept' or 'reject'");
            }
            action
        });
        let at = [key("body"), key("proposals")];
        let proposals = required(v, &fields, "proposals")
            .and_then(|t| list(v, &at, t, (Some(1), Some(MAX_CHOICES)), choice));
        Some(Self { action: action?, proposals: proposals? })
    }
}

fn choice(v: &mut Validator, at: &[LocPart], value: &Tree) -> Option<Choice> {
    let Tree::Object(pairs) = value else {
        v.error(loc(at), DICT);
        return None;
    };
    let fields = Fields(pairs);
    let within = |name: &str| [at, &[key(name)]].concat();
    let proposal_id = match fields.get("id") {
        Some(t) => string(v, &within("id"), t, Some(200)),
        None => {
            v.error(within("id"), FIELD_REQUIRED);
            None
        }
    };
    let statement_ids = match fields.get("statement_ids") {
        None | Some(Tree::Null) => Some(None),
        Some(t) => list(v, &within("statement_ids"), t, (None, Some(500)), int).map(Some),
    };
    let edits = match fields.get("edits") {
        None | Some(Tree::Null) => Some(Vec::new()),
        Some(t) => int_keyed(v, &within("edits"), t),
    };
    Some(Choice { proposal_id: proposal_id?, statement_ids: statement_ids?, edits: edits? })
}

/// The body of an entity stream import (GRAPH-008).
#[derive(Debug, Clone, PartialEq)]
pub struct ImportIn {
    pub evidence_sha256: String,
    /// Files imported under one source share their entity ids.
    pub source: Option<String>,
}

impl ImportIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let at = [key("body"), key("evidence_sha256")];
        let evidence_sha256 =
            required(v, &fields, "evidence_sha256").and_then(|t| string(v, &at, t, None)).filter(|sha| {
                let ok = sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
                if !ok {
                    v.error(loc(&at), "not a lower-case SHA-256 hex digest");
                }
                ok
            });
        let at = [key("body"), key("source")];
        let source = match fields.get("source") {
            None | Some(Tree::Null) => Some(None),
            Some(t) => string(v, &at, t, Some(100)).map(|s| s.trim().to_owned()).and_then(|source| {
                if source.is_empty() || source.contains(char::is_control) {
                    v.error(loc(&at), "a source needs a name, without control characters");
                    return None;
                }
                Some(Some(source))
            }),
        };
        Some(Self { evidence_sha256: evidence_sha256?, source: source? })
    }
}

/// A `datetime` query value as pydantic reads it (lax mode): pydantic's own parser (speedate), an
/// ISO 8601 time, a bare date (midnight), or a Unix timestamp. A time without a zone is read as
/// UTC, as asyncpg sends it on a server in UTC.
pub fn datetime(text: &str) -> Result<OffsetDateTime, String> {
    let config = DateTimeConfig {
        timestamp_unit: speedate::TimestampUnit::Infer,
        time_config: TimeConfig {
            microseconds_precision_overflow_behavior: MicrosecondsPrecisionOverflowBehavior::Truncate,
            unix_timestamp_offset: Some(0),
        },
    };
    let bytes = text.as_bytes();
    let (date, (hour, minute, second, micro), offset) =
        match DateTime::parse_bytes_with_config(bytes, &config) {
            Ok(dt) => (
                dt.date,
                (dt.time.hour, dt.time.minute, dt.time.second, dt.time.microsecond),
                dt.time.tz_offset,
            ),
            Err(_) => match Date::parse_bytes_with_config(bytes, &DateConfig::default()) {
                Ok(d) => (d, (0, 0, 0, 0), None),
                Err(err) => {
                    return Err(format!(
                        "Input should be a valid datetime or date, {}",
                        err.get_documentation().unwrap_or_default()
                    ));
                }
            },
        };
    let invalid = || "Input should be a valid datetime".to_owned();
    let month = Month::try_from(date.month).map_err(|_| invalid())?;
    let day = time::Date::from_calendar_date(i32::from(date.year), month, date.day).map_err(|_| invalid())?;
    let at = time::Time::from_hms_micro(hour, minute, second, micro).map_err(|_| invalid())?;
    let offset = UtcOffset::from_whole_seconds(offset.unwrap_or(0)).map_err(|_| invalid())?;
    Ok(PrimitiveDateTime::new(day, at).assume_offset(offset))
}
