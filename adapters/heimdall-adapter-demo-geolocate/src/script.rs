//! The script a `demo_geolocate` run plays: one entry per round. Pure, no I/O. Port of
//! `demo_geolocate/script.py`.
//!
//! The `script` config is read as the reference reads it: `json.loads` (the SDK's port of it), then
//! `TypeAdapter(list[RoundScript]).validate_python`, field by field in the model's order with
//! pydantic's messages, and a refusal is `InvalidInput` with the text of pydantic's
//! `ValidationError`. A clue or candidate inside a round is read by `heimdall-geoint-types`, which
//! accepts what pydantic accepts; its error text is that crate's, not pydantic's (README).

use std::sync::LazyLock;

use heimdall_adapter_sdk::AdapterError;
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_geoint_types::{CandidateIn, ClueIn, ClueType, ToolRequest, lax};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value};

/// The investigation's subject (SHA-256).
pub const SUBJECT: &str = "$subject";
/// The newest evidence the previous round's tools captured.
pub const LAST_EVIDENCE: &str = "$last_evidence";
/// In a candidate's `supports`: the clues this round added.
pub const CLUES: &str = "$clues";

/// The pydantic release whose error links the reference prints (`errors.pydantic.dev/2.13/v/…`).
const PYDANTIC_DOCS: &str = "https://errors.pydantic.dev/2.13/v/";

/// One round of the script (`RoundScript`, `extra="forbid"`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoundScript {
    /// The round's reasoning line in the trail (at most 2000 characters).
    pub note: String,
    pub clues: Vec<ClueIn>,
    pub candidates: Vec<CandidateIn>,
    pub tools: Vec<ToolRequest>,
    pub done: Option<String>,
    /// Reported as used, as a real round reports what its model calls took (≥ 0).
    pub input_tokens: i64,
    /// Fail the round with this message, after its trail step.
    pub fail: Option<String>,
    /// Stay in the round this long (or until cancelled) before ending it (0 to 600 seconds).
    pub wait_s: f64,
}

impl Default for RoundScript {
    fn default() -> Self {
        Self {
            note: String::new(),
            clues: Vec::new(),
            candidates: Vec::new(),
            tools: Vec::new(),
            done: None,
            input_tokens: 0,
            fail: None,
            wait_s: 0.0,
        }
    }
}

static DEFAULT_SCRIPT: LazyLock<Vec<RoundScript>> = LazyLock::new(|| {
    let mut input = Map::new();
    input.insert("media_sha256".to_owned(), Value::String(SUBJECT.to_owned()));
    let mut clue = ClueIn::new(ClueType::Other);
    clue.summary = "Demo clue from the scripted agent; not a real observation.".to_owned();
    vec![
        RoundScript {
            note: "Demo round 1: look at the file's metadata.".to_owned(),
            tools: vec![ToolRequest {
                tool: "media_metadata".to_owned(),
                input,
                reason: "demo: read metadata".to_owned(),
            }],
            ..RoundScript::default()
        },
        RoundScript {
            note: "Demo round 2: nothing more in the script.".to_owned(),
            clues: vec![clue],
            done: Some("the demo script has nothing left to try".to_owned()),
            ..RoundScript::default()
        },
    ]
});

/// The built-in two-round script (`DEFAULT_SCRIPT`).
pub fn default_script() -> &'static [RoundScript] {
    &DEFAULT_SCRIPT
}

/// The adapter's `script` config: a JSON list of rounds, or nothing (missing, `null`, `""`, `[]`)
/// for the built-in script. A refusal is `InvalidInput`. `json.loads` nested past its depth raises
/// `RecursionError` in the reference, which nothing catches; here that is a panic.
pub fn parse_script(raw: Option<&Value>) -> Result<Vec<RoundScript>, AdapterError> {
    let value = match raw {
        None | Some(Value::Null) => return Ok(default_script().to_vec()),
        Some(Value::String(text)) if text.is_empty() => return Ok(default_script().to_vec()),
        Some(Value::Array(items)) if items.is_empty() => return Ok(default_script().to_vec()),
        Some(Value::String(text)) => match pyjson::loads_str(text) {
            Ok(value) => value,
            Err(e) if e.is_value_error() => return Err(not_a_script(&e.to_string())),
            Err(e) => panic!("{}: {e}", e.exception()),
        },
        Some(other) => from_serde(other),
    };
    validate_script(&value).map_err(|errors| not_a_script(&render(&errors)))
}

fn not_a_script(why: &str) -> AdapterError {
    AdapterError::invalid_input(format!("demo_geolocate: the script is not a list of rounds: {why}"))
}

/// `value` with the placeholders of a tool input replaced, at any depth (dict keys stay as they
/// are). `$last_evidence` with nothing captured is `ParseError`.
pub fn fill(value: &Value, subject: &str, last_evidence: Option<&str>) -> Result<Value, AdapterError> {
    Ok(match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), fill(v, subject, last_evidence)?)))
                .collect::<Result<_, AdapterError>>()?,
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| fill(v, subject, last_evidence)).collect::<Result<_, _>>()?)
        }
        Value::String(text) if text == SUBJECT => Value::String(subject.to_owned()),
        Value::String(text) if text == LAST_EVIDENCE => match last_evidence {
            Some(sha) => Value::String(sha.to_owned()),
            None => {
                return Err(AdapterError::parse_error(format!(
                    "the script uses {LAST_EVIDENCE}, but the last round's tools captured nothing"
                )));
            }
        },
        other => other.clone(),
    })
}

// ---------- pydantic's verdict ----------

/// One step of an error's location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loc {
    Field(String),
    Index(usize),
}

/// One line-error of pydantic's `ValidationError`.
#[derive(Debug, Clone, PartialEq)]
pub struct LineError {
    pub loc: Vec<Loc>,
    pub msg: String,
    /// pydantic's error type (`string_type`, …); None for an error of a clue or candidate, whose
    /// text comes from `heimdall-geoint-types`.
    pub kind: Option<&'static str>,
    pub input: PyJson,
}

impl LineError {
    fn new(loc: Vec<Loc>, msg: impl Into<String>, kind: &'static str, input: &PyJson) -> Self {
        Self { loc, msg: msg.into(), kind: Some(kind), input: input.clone() }
    }
}

/// `str(ValidationError)` of `TypeAdapter(list[RoundScript])`.
pub fn render(errors: &[LineError]) -> String {
    let n = errors.len();
    let mut out = format!("{n} validation error{} for list[RoundScript]", if n == 1 { "" } else { "s" });
    for e in errors {
        out.push('\n');
        if !e.loc.is_empty() {
            let loc: Vec<String> = e
                .loc
                .iter()
                .map(|part| match part {
                    Loc::Field(name) => name.clone(),
                    Loc::Index(i) => i.to_string(),
                })
                .collect();
            out.push_str(&loc.join("."));
            out.push('\n');
        }
        match e.kind {
            Some(kind) => out.push_str(&format!(
                "  {} [type={kind}, input_value={}, input_type={}]\n    For further information visit {PYDANTIC_DOCS}{kind}",
                e.msg,
                truncate(&repr(&e.input)),
                e.input.type_name(),
            )),
            None => out.push_str(&format!("  {}", e.msg)),
        }
    }
    out
}

/// pydantic-core's `truncate_large_string(repr, 50)`: past 50 bytes, the first 25 and the last 24
/// bytes around `...`, each end moved to a character boundary (the start down, the end up).
pub fn truncate(text: &str) -> String {
    const MAX: usize = 50;
    if text.len() <= MAX {
        return text.to_owned();
    }
    let mut start = MAX / 2;
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = text.len() - MAX / 2 + 1;
    while !text.is_char_boundary(end) {
        end += 1;
    }
    format!("{}...{}", &text[..start], &text[end..])
}

/// `repr(value)`. A lone surrogate reads as U+FFFD (Python writes `'\ud800'`; README).
fn repr(value: &PyJson) -> String {
    value.py_repr()
}

/// A config value that isn't a string, as Python holds it.
fn from_serde(value: &Value) -> PyJson {
    match value {
        Value::Null => PyJson::Null,
        Value::Bool(b) => PyJson::Bool(*b),
        Value::Number(n) if n.is_f64() => PyJson::Float(n.as_f64().unwrap_or(f64::NAN)),
        Value::Number(n) => PyJson::Int(n.to_string()),
        Value::String(s) => PyJson::str(s.clone()),
        Value::Array(items) => PyJson::List(items.iter().map(from_serde).collect()),
        Value::Object(map) => {
            PyJson::Dict(map.iter().map(|(k, v)| (k.as_str().into(), from_serde(v))).collect())
        }
    }
}

/// A value as `serde_json` holds it, for the `heimdall-geoint-types` readers. None where it can't:
/// a NaN or an infinity, an int beyond 64 bits.
fn to_serde(value: &PyJson) -> Option<Value> {
    Some(match value {
        PyJson::Null => Value::Null,
        PyJson::Bool(b) => Value::Bool(*b),
        PyJson::Int(digits) => {
            if let Ok(i) = digits.parse::<i64>() {
                Value::Number(i.into())
            } else {
                Value::Number(digits.parse::<u64>().ok()?.into())
            }
        }
        PyJson::Float(f) => Value::Number(Number::from_f64(*f)?),
        PyJson::Str(s) => Value::String(s.to_string()),
        PyJson::List(items) => Value::Array(items.iter().map(to_serde).collect::<Option<_>>()?),
        PyJson::Dict(pairs) => Value::Object(
            pairs.iter().map(|(k, v)| Some((k.to_string(), to_serde(v)?))).collect::<Option<_>>()?,
        ),
    })
}

fn at(loc: &[Loc], part: Loc) -> Vec<Loc> {
    let mut out = loc.to_vec();
    out.push(part);
    out
}

fn field(loc: &[Loc], name: &str) -> Vec<Loc> {
    at(loc, Loc::Field(name.to_owned()))
}

/// Python's `len(str)`: code points.
fn py_len(s: &pyjson::PyStr) -> usize {
    if s.has_lone_surrogate() { s.code_points().len() } else { s.chars().count() }
}

/// A `str` field with an optional `min_length`/`max_length`.
fn string(
    errors: &mut Vec<LineError>,
    loc: Vec<Loc>,
    value: &PyJson,
    min: usize,
    max: Option<usize>,
) -> Option<String> {
    let PyJson::Str(s) = value else {
        errors.push(LineError::new(loc, "Input should be a valid string", "string_type", value));
        return None;
    };
    let n = py_len(s);
    if n < min {
        let msg = format!("String should have at least {min} character{}", if min == 1 { "" } else { "s" });
        errors.push(LineError::new(loc, msg, "string_too_short", value));
        return None;
    }
    if let Some(max) = max
        && n > max
    {
        let msg = format!("String should have at most {max} character{}", if max == 1 { "" } else { "s" });
        errors.push(LineError::new(loc, msg, "string_too_long", value));
        return None;
    }
    Some(s.to_string())
}

/// A `str | None` field.
fn opt_string(errors: &mut Vec<LineError>, loc: Vec<Loc>, value: &PyJson) -> Option<Option<String>> {
    match value {
        PyJson::Null => Some(None),
        other => string(errors, loc, other, 0, None).map(Some),
    }
}

/// pydantic's error type for a message of `lax::int` / `lax::float`.
fn number_kind(msg: &str) -> &'static str {
    match msg {
        "Input should be a valid integer" => "int_type",
        "Input should be a valid integer, unable to parse string as an integer" => "int_parsing",
        "Input should be a valid integer, got a number with a fractional part" => "int_from_float",
        "Input should be a finite number" => "finite_number",
        "Unable to parse input string as an integer, exceeded maximum size" => "int_parsing_size",
        "Input should be a valid number, unable to parse string as a number" => "float_parsing",
        "Input should be a valid number" => "float_type",
        _ => "int_parsing_size",
    }
}

/// An `int` field with `ge=0`. Ints are `i64` here (README).
fn tokens(errors: &mut Vec<LineError>, loc: Vec<Loc>, value: &PyJson) -> Option<i64> {
    let read = match value {
        PyJson::Float(f) if !f.is_finite() => Err("Input should be a finite number".to_owned()),
        PyJson::Int(digits) if digits.parse::<i64>().is_err() => {
            Err("Input should be a valid integer, the number is too large here".to_owned())
        }
        other => match to_serde(other) {
            Some(v) => lax::int(&v),
            None => Err("Input should be a valid integer".to_owned()),
        },
    };
    match read {
        Err(msg) => {
            let kind = number_kind(&msg);
            errors.push(LineError::new(loc, msg, kind, value));
            None
        }
        Ok(n) if n < 0 => {
            errors.push(LineError::new(
                loc,
                "Input should be greater than or equal to 0",
                "greater_than_equal",
                value,
            ));
            None
        }
        Ok(n) => Some(n),
    }
}

/// A `float` field with `ge=0, le=600` (pydantic checks `le` first, so NaN fails it).
fn wait(errors: &mut Vec<LineError>, loc: Vec<Loc>, value: &PyJson) -> Option<f64> {
    let read = match value {
        PyJson::Float(f) => Ok(*f),
        // `float(int)`, correctly rounded; the digits of a JSON int always parse.
        PyJson::Int(digits) => Ok(digits.parse::<f64>().unwrap_or(f64::NAN)),
        other => match to_serde(other) {
            Some(v) => lax::float(&v),
            None => Err("Input should be a valid number".to_owned()),
        },
    };
    match read {
        Err(msg) => {
            let kind = number_kind(&msg);
            errors.push(LineError::new(loc, msg, kind, value));
            None
        }
        Ok(f) if f.is_nan() || f > 600.0 => {
            errors.push(LineError::new(
                loc,
                "Input should be less than or equal to 600",
                "less_than_equal",
                value,
            ));
            None
        }
        Ok(f) if f < 0.0 => {
            errors.push(LineError::new(
                loc,
                "Input should be greater than or equal to 0",
                "greater_than_equal",
                value,
            ));
            None
        }
        Ok(f) => Some(f),
    }
}

/// A `list[Model]` field, each item read by `item`.
fn list<T>(
    errors: &mut Vec<LineError>,
    loc: &[Loc],
    value: &PyJson,
    item: impl Fn(&mut Vec<LineError>, Vec<Loc>, &PyJson) -> Option<T>,
) -> Option<Vec<T>> {
    let PyJson::List(items) = value else {
        errors.push(LineError::new(loc.to_vec(), "Input should be a valid list", "list_type", value));
        return None;
    };
    let before = errors.len();
    let out: Vec<Option<T>> =
        items.iter().enumerate().map(|(i, v)| item(errors, at(loc, Loc::Index(i)), v)).collect();
    if errors.len() > before {
        return None;
    }
    out.into_iter().collect()
}

/// A clue or candidate: refused as pydantic refuses a non-dict, else read by
/// `heimdall-geoint-types` (its error text, not pydantic's).
fn nested<T: DeserializeOwned>(
    errors: &mut Vec<LineError>,
    loc: Vec<Loc>,
    value: &PyJson,
    model: &str,
) -> Option<T> {
    if !matches!(value, PyJson::Dict(_)) {
        let msg = format!("Input should be a valid dictionary or instance of {model}");
        errors.push(LineError::new(loc, msg, "model_type", value));
        return None;
    }
    let Some(json) = to_serde(value) else {
        errors.push(LineError {
            loc,
            msg: format!("{model}: a NaN, an infinity or an int beyond 64 bits is not read here"),
            kind: None,
            input: value.clone(),
        });
        return None;
    };
    match serde_path_to_error::deserialize::<_, T>(json) {
        Ok(v) => Some(v),
        Err(e) => {
            let mut loc = loc;
            for segment in e.path().iter() {
                match segment {
                    serde_path_to_error::Segment::Map { key } => loc.push(Loc::Field(key.clone())),
                    serde_path_to_error::Segment::Seq { index } => loc.push(Loc::Index(*index)),
                    serde_path_to_error::Segment::Enum { variant } => loc.push(Loc::Field(variant.clone())),
                    serde_path_to_error::Segment::Unknown => {}
                }
            }
            errors.push(LineError { loc, msg: e.inner().to_string(), kind: None, input: value.clone() });
            None
        }
    }
}

/// `ToolRequest` (`extra="forbid"`): `tool` 1 to 80 characters, `input` a dict, `reason` at most
/// 1000 characters.
fn tool_request(errors: &mut Vec<LineError>, loc: Vec<Loc>, value: &PyJson) -> Option<ToolRequest> {
    let PyJson::Dict(pairs) = value else {
        let msg = "Input should be a valid dictionary or instance of ToolRequest";
        errors.push(LineError::new(loc, msg, "model_type", value));
        return None;
    };
    let get = |name: &str| value.get(name);
    let before = errors.len();
    let tool = match get("tool") {
        None => {
            errors.push(LineError::new(field(&loc, "tool"), "Field required", "missing", value));
            None
        }
        Some(v) => string(errors, field(&loc, "tool"), v, 1, Some(80)),
    };
    let input = match get("input") {
        None => Some(Map::new()),
        Some(v @ PyJson::Dict(_)) => match to_serde(v) {
            Some(Value::Object(map)) => Some(map),
            _ => {
                errors.push(LineError {
                    loc: field(&loc, "input"),
                    msg: "ToolRequest: a NaN, an infinity or an int beyond 64 bits is not read here"
                        .to_owned(),
                    kind: None,
                    input: v.clone(),
                });
                None
            }
        },
        Some(v) => {
            errors.push(LineError::new(
                field(&loc, "input"),
                "Input should be a valid dictionary",
                "dict_type",
                v,
            ));
            None
        }
    };
    let reason = match get("reason") {
        None => Some(String::new()),
        Some(v) => string(errors, field(&loc, "reason"), v, 0, Some(1000)),
    };
    extras(errors, &loc, pairs, &["tool", "input", "reason"]);
    if errors.len() > before {
        return None;
    }
    Some(ToolRequest { tool: tool?, input: input?, reason: reason? })
}

/// `extra="forbid"`: every key that isn't a field, after the fields, in the order given.
fn extras(errors: &mut Vec<LineError>, loc: &[Loc], pairs: &[(pyjson::PyStr, PyJson)], fields: &[&str]) {
    for (k, v) in pairs {
        if !fields.iter().any(|f| k == f) {
            errors.push(LineError::new(
                field(loc, k),
                "Extra inputs are not permitted",
                "extra_forbidden",
                v,
            ));
        }
    }
}

const ROUND_FIELDS: [&str; 8] =
    ["note", "clues", "candidates", "tools", "done", "input_tokens", "fail", "wait_s"];

fn round_script(errors: &mut Vec<LineError>, loc: Vec<Loc>, value: &PyJson) -> Option<RoundScript> {
    let PyJson::Dict(pairs) = value else {
        let msg = "Input should be a valid dictionary or instance of RoundScript";
        errors.push(LineError::new(loc, msg, "model_type", value));
        return None;
    };
    let before = errors.len();
    let mut out = RoundScript::default();
    // A repeated key keeps its first place and its last value (`json.loads` already did that).
    for name in ROUND_FIELDS {
        let Some(v) = value.get(name) else { continue };
        let here = field(&loc, name);
        match name {
            "note" => {
                if let Some(s) = string(errors, here, v, 0, Some(2000)) {
                    out.note = s;
                }
            }
            "clues" => {
                if let Some(items) = list(errors, &here, v, |e, l, x| nested::<ClueIn>(e, l, x, "ClueIn")) {
                    out.clues = items;
                }
            }
            "candidates" => {
                if let Some(items) =
                    list(errors, &here, v, |e, l, x| nested::<CandidateIn>(e, l, x, "CandidateIn"))
                {
                    out.candidates = items;
                }
            }
            "tools" => {
                if let Some(items) = list(errors, &here, v, tool_request) {
                    out.tools = items;
                }
            }
            "done" => {
                if let Some(s) = opt_string(errors, here, v) {
                    out.done = s;
                }
            }
            "input_tokens" => {
                if let Some(n) = tokens(errors, here, v) {
                    out.input_tokens = n;
                }
            }
            "fail" => {
                if let Some(s) = opt_string(errors, here, v) {
                    out.fail = s;
                }
            }
            _ => {
                if let Some(f) = wait(errors, here, v) {
                    out.wait_s = f;
                }
            }
        }
    }
    extras(errors, &loc, pairs, &ROUND_FIELDS);
    (errors.len() == before).then_some(out)
}

/// `TypeAdapter(list[RoundScript]).validate_python(value)`: the rounds, or every error in
/// pydantic's order.
pub fn validate_script(value: &PyJson) -> Result<Vec<RoundScript>, Vec<LineError>> {
    let mut errors = Vec::new();
    let rounds = list(&mut errors, &[], value, round_script);
    match rounds {
        Some(rounds) if errors.is_empty() => Ok(rounds),
        _ => Err(errors),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    #[test]
    fn truncate_is_pydantic_cores() {
        let x49 = format!("'{}'", "x".repeat(49));
        assert_eq!(truncate(&x49), format!("'{}...{}'", "x".repeat(24), "x".repeat(23)));
        let e = format!("'x{}'", "é".repeat(40));
        assert_eq!(truncate(&e), format!("'x{}...{}'", "é".repeat(11), "é".repeat(11)));
        let fire = format!("'{}'", "\u{1f525}".repeat(20));
        assert_eq!(truncate(&fire), format!("'{}...{}'", "\u{1f525}".repeat(6), "\u{1f525}".repeat(5)));
        assert_eq!(truncate("'short'"), "'short'");
    }

    #[test]
    fn nothing_is_the_default_script() {
        for raw in [None, Some(json!(null)), Some(json!("")), Some(json!([]))] {
            assert_eq!(parse_script(raw.as_ref()).unwrap(), default_script());
        }
        assert_eq!(parse_script(Some(&json!("[]"))).unwrap(), Vec::<RoundScript>::new());
    }

    #[test]
    fn fill_leaves_keys_alone() {
        let v = json!({"$subject": ["$subject", 1, "$subjects"]});
        assert_eq!(fill(&v, "s", None).unwrap(), json!({"$subject": ["s", 1, "$subjects"]}));
    }
}
