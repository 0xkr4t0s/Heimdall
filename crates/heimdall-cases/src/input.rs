//! Request bodies read as the reference's pydantic models read them (`CaseIn`, `CasePatch`,
//! `NoteIn`, `NotePatch`).
//!
//! A body is read twice: [`RawBody`] gives FastAPI's answers for a body that is missing, not JSON or
//! not parseable, then the text is read again into [`Tree`], which keeps an object's keys in the order
//! sent and, for a key sent twice, its last value (a Python dict). Each model is then checked field
//! by field, in the model's field order, every error reported with pydantic's location and message.

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use heimdall_http::body::{NOT_AN_OBJECT, RawBody};
use heimdall_http::params::{BOOL_PARSING, FIELD_REQUIRED, StrRule, Validator, literal_message, parse_bool};
use heimdall_http::problem::LocPart;
use heimdall_http::{Problem, pyjson};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};

use crate::service::{CASE_STATUSES, CaseChanges, LLM_POLICIES};

const STRING: &str = "Input should be a valid string";
const LIST: &str = "Input should be a valid list";
const BOOL: &str = "Input should be a valid boolean";

/// A parsed JSON document whose objects keep their keys in the order sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Tree {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Tree>),
    Object(Vec<(String, Tree)>),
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
    /// A JSON body, for tests.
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
    fn fields(&self, v: &mut Validator) -> Option<&[(String, Tree)]> {
        match (&self.raw, &self.tree) {
            (RawBody::Missing | RawBody::Json(Value::Null), _) => {
                v.error(vec![LocPart::from("body")], FIELD_REQUIRED);
                None
            }
            (_, Some(Tree::Object(pairs))) => Some(pairs),
            _ => {
                v.error(vec![LocPart::from("body")], NOT_AN_OBJECT);
                None
            }
        }
    }
}

fn get<'t>(fields: &'t [(String, Tree)], name: &str) -> Option<&'t Tree> {
    fields.iter().find(|(k, _)| k == name).map(|(_, t)| t)
}

fn at(field: &str) -> Vec<LocPart> {
    vec![LocPart::from("body"), LocPart::from(field)]
}

/// A `str` field with length bounds (code points, as pydantic counts them).
fn string(v: &mut Validator, loc: Vec<LocPart>, value: &Tree, rule: &StrRule) -> Option<String> {
    let Tree::String(s) = value else {
        v.error(loc, STRING);
        return None;
    };
    if let Err(msg) = rule.check(s) {
        v.error(loc, msg);
        return None;
    }
    Some(s.clone())
}

/// `list[str]` with an upper bound on its length: a list that is too long is refused as a whole,
/// before its items are read.
fn strings(v: &mut Validator, field: &str, value: &Tree, max: usize) -> Option<Vec<String>> {
    let Tree::Array(items) = value else {
        v.error(at(field), LIST);
        return None;
    };
    if items.len() > max {
        let noun = if max == 1 { "item" } else { "items" };
        v.error(
            at(field),
            format!("List should have at most {max} {noun} after validation, not {}", items.len()),
        );
        return None;
    }
    let before = v.errors().len();
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let mut loc = at(field);
        loc.push(LocPart::from(i));
        if let Some(s) = string(v, loc, item, &StrRule::any()) {
            out.push(s);
        }
    }
    (v.errors().len() == before).then_some(out)
}

/// A `Literal[...]` field: only the exact strings.
fn choice(v: &mut Validator, field: &str, value: &Tree, choices: &[&str]) -> Option<String> {
    match value {
        Tree::String(s) if choices.contains(&s.as_str()) => Some(s.clone()),
        _ => {
            v.error(at(field), literal_message(choices));
            None
        }
    }
}

/// A `bool` field in pydantic's lax mode: `true`/`false`, the integers 0 and 1, the floats 0.0 and
/// 1.0, and the strings pydantic reads as booleans (`"yes"`, `"off"`, ...). Other integers that fit
/// 64 bits and other strings are "unable to interpret"; anything else is not a boolean at all.
fn boolean(v: &mut Validator, field: &str, value: &Tree) -> Option<bool> {
    let read = match value {
        Tree::Bool(b) => Ok(*b),
        Tree::Number(n) => match (n.as_i64(), n.is_f64()) {
            (Some(0), _) => Ok(false),
            (Some(1), _) => Ok(true),
            (Some(_), _) => Err(BOOL_PARSING),
            (None, true) => match n.as_f64() {
                Some(0.0) => Ok(false),
                Some(1.0) => Ok(true),
                // pydantic reads a whole float in i64's range as that integer first.
                Some(f)
                    if f.fract() == 0.0
                        && (-9.223_372_036_854_775_808e18..9.223_372_036_854_775_808e18).contains(&f) =>
                {
                    Err(BOOL_PARSING)
                }
                _ => Err(BOOL),
            },
            (None, false) => Err(BOOL),
        },
        Tree::String(s) => parse_bool(s).ok_or(BOOL_PARSING),
        _ => Err(BOOL),
    };
    match read {
        Ok(b) => Some(b),
        Err(msg) => {
            v.error(at(field), msg);
            None
        }
    }
}

fn title_rule() -> StrRule {
    StrRule::any().min_length(1).max_length(300)
}

fn description_rule() -> StrRule {
    StrRule::any().max_length(20000)
}

fn body_md_rule() -> StrRule {
    StrRule::any().min_length(1).max_length(200_000)
}
const MAX_TAGS: usize = 50;

/// `CaseIn`.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseIn {
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub llm_policy: String,
}

impl CaseIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let title = match get(fields, "title") {
            Some(t) => string(v, at("title"), t, &title_rule()),
            None => {
                v.error(at("title"), FIELD_REQUIRED);
                None
            }
        };
        let description = get(fields, "description")
            .map_or(Some(String::new()), |t| string(v, at("description"), t, &description_rule()));
        let tags = get(fields, "tags").map_or(Some(Vec::new()), |t| strings(v, "tags", t, MAX_TAGS));
        let llm_policy = get(fields, "llm_policy")
            .map_or(Some("hosted".to_owned()), |t| choice(v, "llm_policy", t, &LLM_POLICIES));
        Some(Self { title: title?, description: description?, tags: tags?, llm_policy: llm_policy? })
    }
}

/// An optional field (`X | None = None`): absent and `null` are both `None`.
fn optional<T>(
    fields: &[(String, Tree)],
    name: &str,
    read: impl FnOnce(&Tree) -> Option<T>,
) -> Option<Option<T>> {
    match get(fields, name) {
        None | Some(Tree::Null) => Some(None),
        Some(t) => read(t).map(Some),
    }
}

/// `CasePatch`, as the changes the service takes.
pub fn read_case_patch(v: &mut Validator, body: &Body) -> Option<CaseChanges> {
    let fields = body.fields(v)?;
    let title = optional(fields, "title", |t| string(v, at("title"), t, &title_rule()));
    let description =
        optional(fields, "description", |t| string(v, at("description"), t, &description_rule()));
    let tags = optional(fields, "tags", |t| strings(v, "tags", t, MAX_TAGS));
    let status = optional(fields, "status", |t| choice(v, "status", t, &CASE_STATUSES));
    let noisy_actions = optional(fields, "noisy_actions", |t| boolean(v, "noisy_actions", t));
    let llm_policy = optional(fields, "llm_policy", |t| choice(v, "llm_policy", t, &LLM_POLICIES));
    Some(CaseChanges {
        title: title?,
        description: description?,
        tags: tags?,
        noisy_actions: noisy_actions?,
        llm_policy: llm_policy?,
        status: status?,
    })
}

/// `NoteIn`.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteIn {
    pub body_md: String,
    pub entity_id: Option<String>,
}

fn body_md(v: &mut Validator, fields: &[(String, Tree)]) -> Option<String> {
    match get(fields, "body_md") {
        Some(t) => string(v, at("body_md"), t, &body_md_rule()),
        None => {
            v.error(at("body_md"), FIELD_REQUIRED);
            None
        }
    }
}

impl NoteIn {
    pub fn read(v: &mut Validator, body: &Body) -> Option<Self> {
        let fields = body.fields(v)?;
        let body_md = body_md(v, fields);
        let entity_id = optional(fields, "entity_id", |t| string(v, at("entity_id"), t, &StrRule::any()));
        Some(Self { body_md: body_md?, entity_id: entity_id? })
    }
}

/// `NotePatch`: the new text.
pub fn read_note_patch(v: &mut Validator, body: &Body) -> Option<String> {
    let fields = body.fields(v)?;
    body_md(v, fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(text: &str, read: fn(&mut Validator, &Body) -> bool) -> Vec<String> {
        let body = Body::json(text).unwrap_or_else(|_| panic!("{text}"));
        let mut v = Validator::new();
        read(&mut v, &body);
        v.errors().iter().map(|e| format!("{:?} {}", e.loc, e.msg)).collect()
    }

    #[test]
    fn booleans_read_as_pydantic_reads_them() {
        let patch = |v: &mut Validator, b: &Body| read_case_patch(v, b).is_some();
        for ok in ["true", "0", "1", "1.0", "-0.0", "\"yes\"", "\"OFF\"", "\"t\"", "null"] {
            assert!(errors(&format!("{{\"noisy_actions\": {ok}}}"), patch).is_empty(), "{ok}");
        }
        for (bad, msg) in [
            ("2", BOOL_PARSING),
            ("-1", BOOL_PARSING),
            ("1.5", BOOL),
            ("2.0", BOOL_PARSING),
            ("-1.0", BOOL_PARSING),
            ("1e15", BOOL_PARSING),
            ("9.2e18", BOOL_PARSING),
            ("9.3e18", BOOL),
            ("1e30", BOOL),
            ("9223372036854775808", BOOL),
            ("\" yes \"", BOOL_PARSING),
            ("\"\"", BOOL_PARSING),
            ("[]", BOOL),
        ] {
            let got = errors(&format!("{{\"noisy_actions\": {bad}}}"), patch);
            assert_eq!(got.len(), 1, "{bad}");
            assert!(got[0].ends_with(msg), "{bad}: {}", got[0]);
        }
    }
}
