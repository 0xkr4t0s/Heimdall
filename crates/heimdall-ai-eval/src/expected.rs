//! One line of `expected.jsonl`, read as `ExpectedDoc.model_validate_json(line)` reads it: pydantic's
//! lax JSON mode, `extra="forbid"`, fields by alias or by name (`populate_by_name`), and, when the
//! line is refused, `str(ValidationError)` with every error in pydantic's order.

use heimdall_adapter_sdk::pyjson::{self, PyJson};

const DOCS: &str = "https://errors.pydantic.dev/2.13/v/";
const ORIGINS: [&str; 5] = ["upload", "capture", "download", "api", "derived"];

/// An expected entity (`ExpectedEntity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedEntity {
    pub id: String,
    /// One or more acceptable schemata; recall is counted under the first.
    pub schemata: Vec<String>,
    /// Identifying values; the first exactly as the text has it.
    pub names: Vec<String>,
    pub optional: bool,
}

/// An expected relation (`ExpectedRelation`): a relationship entity, or a link on an entity when
/// `prop` is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedRelation {
    pub schemata: Vec<String>,
    pub prop: Option<String>,
    pub from: String,
    pub to: String,
    pub optional: bool,
}

/// What a correct extraction finds in one document (`ExpectedDoc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedDoc {
    pub doc: String,
    pub origin: String,
    pub source_url: Option<String>,
    pub original_name: Option<String>,
    pub entities: Vec<ExpectedEntity>,
    pub relations: Vec<ExpectedRelation>,
}

impl ExpectedDoc {
    /// A document with nothing expected, as `ExpectedDoc(doc=...)` makes it.
    pub fn named(doc: impl Into<String>) -> Self {
        Self {
            doc: doc.into(),
            origin: "upload".to_owned(),
            source_url: None,
            original_name: None,
            entities: Vec::new(),
            relations: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
enum Loc {
    Field(String),
    Index(usize),
}

#[derive(Debug, Clone)]
struct LineError {
    loc: Vec<Loc>,
    kind: &'static str,
    msg: String,
    input: Input,
}

/// The value an error shows: a JSON value, or (for invalid JSON) the line itself.
#[derive(Debug, Clone)]
enum Input {
    Value(PyJson),
    Text(String),
}

/// `ExpectedDoc.model_validate_json(line)`; the `Err` is `str(ValidationError)`.
///
/// pydantic parses with jiter, which takes `NaN`, `Infinity`, `-Infinity` and numbers past f64's
/// range but refuses a lone surrogate escape; Python's `json` takes all of them. A line serde_json
/// refuses is read with the Python reader when serde_json takes it once those tokens are blanked
/// out (or stops only at its own nesting limit); otherwise serde_json's error on the blanked line is
/// jiter's.
pub fn validate_line(line: &str) -> Result<ExpectedDoc, String> {
    let value = match serde_json::from_str::<serde_json::Value>(line) {
        Ok(_) => pyjson::loads_str(line).ok(),
        Err(_) => {
            let blanked = blank_jiter_extras(line);
            match serde_json::from_str::<serde_json::Value>(&blanked) {
                Ok(_) => pyjson::loads_str(line).ok(),
                Err(e) if e.to_string().starts_with("recursion limit exceeded") => pyjson::loads_str(line)
                    .ok()
                    .filter(|v| !v.has_lone_surrogate())
                    .map(Some)
                    .ok_or_else(|| json_invalid(line, jiter_message(&blanked, &e)))?,
                Err(e) => return Err(json_invalid(line, jiter_message(&blanked, &e))),
            }
        }
    };
    let Some(value) = value else {
        // serde_json took it and Python's reader didn't: nesting past the Python reader's depth.
        return Err(render(&[LineError {
            loc: Vec::new(),
            kind: "json_invalid",
            msg: "Invalid JSON: recursion limit exceeded".to_owned(),
            input: Input::Text(line.to_owned()),
        }]));
    };
    let mut errors = Vec::new();
    let doc = model(&value, &[], &mut errors, doc_fields);
    match doc {
        Some(doc) if errors.is_empty() => Ok(doc),
        _ => Err(render(&errors)),
    }
}

/// The line with the tokens jiter reads and serde_json refuses (`NaN`, `Infinity`, `-Infinity` and
/// numbers past f64's range, which jiter makes infinite) replaced by `0` and spaces, so that
/// serde_json stops where jiter does. A token right after a letter, digit or sign is left alone (it
/// isn't one, or the line is already broken there).
fn blank_jiter_extras(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = b.to_vec();
    let mut blank = |at: usize, len: usize| {
        out[at] = b'0';
        out[at + 1..at + len].fill(b' ');
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let after_word =
            i > 0 && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'.' | b'+' | b'-'));
        if c == b'"' {
            i += 1;
            while i < b.len() {
                match b[i] {
                    b'\\' => i += 2,
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        if after_word {
            i += 1;
            continue;
        }
        let rest = &b[i..];
        if rest.starts_with(b"NaN") {
            blank(i, 3);
            i += 3;
        } else if rest.starts_with(b"Infinity") {
            blank(i, 8);
            i += 8;
        } else if rest.starts_with(b"-Infinity") {
            blank(i, 9);
            i += 9;
        } else if c == b'-' || c.is_ascii_digit() {
            let len = json_number_len(rest);
            if len > 0 && line[i..i + len].parse::<f64>().is_ok_and(f64::is_infinite) {
                blank(i, len);
            }
            i += len.max(1);
        } else {
            i += 1;
        }
    }
    // Only ASCII bytes outside strings were replaced by ASCII bytes.
    String::from_utf8(out).unwrap_or_else(|_| line.to_owned())
}

/// The length of the JSON number at the start of `b` (0 if there is none).
fn json_number_len(b: &[u8]) -> usize {
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let mut i = usize::from(b.first() == Some(&b'-'));
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(c) if c.is_ascii_digit() => i += digits(i),
        _ => return 0,
    }
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1 + digits(i + 1);
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        let n = digits(i + 1 + sign);
        if n > 0 {
            i += 1 + sign + n;
        }
    }
    i
}

fn json_invalid(line: &str, message: String) -> String {
    render(&[LineError {
        loc: Vec::new(),
        kind: "json_invalid",
        msg: format!("Invalid JSON: {message}"),
        input: Input::Text(line.to_owned()),
    }])
}

/// jiter's message for a line that isn't JSON. jiter gives serde_json's messages and positions
/// (columns count bytes), except for a `\u` escape whose four hex digits aren't: serde_json points
/// past the four characters, jiter at the first that isn't a hex digit.
fn jiter_message(line: &str, e: &serde_json::Error) -> String {
    let text = e.to_string();
    // A value that starts like `NaN` or `Infinity` (after a `-`) and isn't: jiter reads it as a
    // keyword, as serde_json reads `true`, and stops at the first byte that differs.
    if text.starts_with("expected value at line 1 column ")
        || text.starts_with("invalid number at line 1 column ")
    {
        let bytes = line.as_bytes();
        let start = e.column().saturating_sub(1);
        let opens = |at: usize| {
            at == 0 || matches!(bytes[at - 1], b' ' | b'\t' | b'\n' | b'\r' | b',' | b':' | b'[' | b'{')
        };
        let signed = start > 0 && bytes[start - 1] == b'-' && opens(start - 1);
        let keyword: Option<&[u8]> = match bytes.get(start) {
            Some(b'I') if opens(start) || signed => Some(b"Infinity"),
            Some(b'N') if opens(start) => Some(b"NaN"),
            _ => None,
        };
        if let Some(keyword) = keyword {
            let same = bytes[start..].iter().zip(keyword).take_while(|(a, b)| a == b).count();
            return if start + same >= bytes.len() {
                format!("EOF while parsing a value at line 1 column {}", bytes.len())
            } else {
                format!("expected ident at line 1 column {}", start + same + 1)
            };
        }
    }
    if text.starts_with("invalid escape at line 1 column ") {
        let bytes = line.as_bytes();
        let at = e.column().checked_sub(5);
        if let Some(u) = at.filter(|&u| u >= 1 && bytes.get(u) == Some(&b'u') && bytes[u - 1] == b'\\')
            && let Some(bad) = (u + 1..u + 5).find(|&i| !bytes.get(i).is_some_and(u8::is_ascii_hexdigit))
        {
            return format!("invalid escape at line 1 column {}", bad + 1);
        }
    }
    text
}

fn render(errors: &[LineError]) -> String {
    let n = errors.len();
    let mut out = format!("{n} validation error{} for ExpectedDoc", if n == 1 { "" } else { "s" });
    for e in errors {
        out.push('\n');
        if !e.loc.is_empty() {
            let loc: Vec<String> = e
                .loc
                .iter()
                .map(|part| match part {
                    // pydantic-core puts a field name holding a dot between backticks.
                    Loc::Field(name) if name.contains('.') => format!("`{name}`"),
                    Loc::Field(name) => name.clone(),
                    Loc::Index(i) => i.to_string(),
                })
                .collect();
            out.push_str(&loc.join("."));
            out.push('\n');
        }
        let (shown, type_name) = match &e.input {
            Input::Value(v) => (v.py_repr(), v.type_name()),
            Input::Text(t) => (heimdall_ai::pystr::py_repr(t), "str"),
        };
        out.push_str(&format!(
            "  {} [type={}, input_value={}, input_type={type_name}]\n    For further information visit {DOCS}{}",
            e.msg,
            e.kind,
            truncate(&shown),
            e.kind
        ));
    }
    out
}

/// pydantic-core's `truncate_large_string(repr, 50)`: past 50 bytes, the first 25 and the last 24
/// bytes around `...`, each end moved to a character boundary (the start down, the end up).
fn truncate(text: &str) -> String {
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

fn field(name: &str) -> Loc {
    Loc::Field(name.to_owned())
}

fn at(loc: &[Loc], part: Loc) -> Vec<Loc> {
    let mut out = loc.to_vec();
    out.push(part);
    out
}

fn error(
    errors: &mut Vec<LineError>,
    loc: Vec<Loc>,
    kind: &'static str,
    msg: impl Into<String>,
    input: &PyJson,
) {
    errors.push(LineError { loc, kind, msg: msg.into(), input: Input::Value(input.clone()) });
}

/// The fields of a model: (alias, name). The alias is looked up first, then the name.
type Fields = &'static [(&'static str, &'static str)];

/// A model: an object, its extra keys refused (reported first, in input order), then each field in
/// declaration order through `build`.
fn model<T>(
    value: &PyJson,
    loc: &[Loc],
    errors: &mut Vec<LineError>,
    build: fn(&Obj<'_>, &[Loc], &mut Vec<LineError>) -> Option<T>,
) -> Option<T> {
    let Some(pairs) = value.as_dict() else {
        error(errors, loc.to_vec(), "model_type", "Input should be an object", value);
        return None;
    };
    let obj = Obj { value, pairs };
    build(&obj, loc, errors)
}

struct Obj<'a> {
    value: &'a PyJson,
    pairs: &'a [(pyjson::PyStr, PyJson)],
}

impl Obj<'_> {
    fn extras(&self, fields: Fields, loc: &[Loc], errors: &mut Vec<LineError>) {
        for (key, v) in self.pairs {
            let key = key.as_str();
            if !fields.iter().any(|(alias, name)| key == *alias || key == *name) {
                error(
                    errors,
                    at(loc, Loc::Field(key.to_owned())),
                    "extra_forbidden",
                    "Extra inputs are not permitted",
                    v,
                );
            }
        }
    }

    fn get(&self, alias: &str, name: &str) -> Option<&PyJson> {
        self.found(alias, name).map(|(_, v)| v)
    }

    /// The field's value and the key it was found under, which is where pydantic reports its errors.
    fn found<'k>(&self, alias: &'k str, name: &'k str) -> Option<(&'k str, &PyJson)> {
        self.value.get(alias).map(|v| (alias, v)).or_else(|| self.value.get(name).map(|v| (name, v)))
    }

    /// A required field: `missing` when absent.
    fn required<'k>(
        &self,
        alias: &'k str,
        name: &'k str,
        loc: &[Loc],
        errors: &mut Vec<LineError>,
    ) -> Option<(&'k str, &PyJson)> {
        let found = self.found(alias, name);
        if found.is_none() {
            error(errors, at(loc, Loc::Field(alias.to_owned())), "missing", "Field required", self.value);
        }
        found
    }
}

fn string(value: &PyJson, loc: Vec<Loc>, errors: &mut Vec<LineError>) -> Option<String> {
    match value.as_str() {
        Some(s) => Some(s.to_owned()),
        None => {
            error(errors, loc, "string_type", "Input should be a valid string", value);
            None
        }
    }
}

fn optional_string(
    value: Option<&PyJson>,
    loc: Vec<Loc>,
    errors: &mut Vec<LineError>,
) -> Option<Option<String>> {
    match value {
        None | Some(PyJson::Null) => Some(None),
        Some(v) => string(v, loc, errors).map(Some),
    }
}

/// pydantic's lax `bool` from JSON.
fn boolean(value: Option<&PyJson>, loc: Vec<Loc>, errors: &mut Vec<LineError>) -> Option<bool> {
    let Some(value) = value else {
        return Some(false);
    };
    const PARSING: &str = "Input should be a valid boolean, unable to interpret input";
    match value {
        PyJson::Bool(b) => Some(*b),
        // jiter reads an integer of 19 digits or more as a big int, which isn't a boolean at all.
        PyJson::Int(digits) if digits.trim_start_matches('-').len() < 19 => match digits.parse::<i64>() {
            Ok(0) => Some(false),
            Ok(1) => Some(true),
            _ => {
                error(errors, loc, "bool_parsing", PARSING, value);
                None
            }
        },
        PyJson::Float(f) if *f == 0.0 => Some(false),
        PyJson::Float(f) if *f == 1.0 => Some(true),
        // A whole float strictly inside i64 is read as an integer first.
        PyJson::Float(f)
            if f.fract() == 0.0 && *f > -9_223_372_036_854_775_808.0 && *f < 9_223_372_036_854_775_808.0 =>
        {
            error(errors, loc, "bool_parsing", PARSING, value);
            None
        }
        PyJson::Str(s) => match s.as_str().to_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
            "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
            _ => {
                error(errors, loc, "bool_parsing", PARSING, value);
                None
            }
        },
        _ => {
            error(errors, loc, "bool_type", "Input should be a valid boolean", value);
            None
        }
    }
}

/// `list[str]` with `min_length=1`; `noun` is how the length error names it (`List`, or `Value`
/// after the schemata's before-validator).
fn strings(value: &PyJson, loc: &[Loc], errors: &mut Vec<LineError>, noun: &str) -> Option<Vec<String>> {
    let PyJson::List(items) = value else {
        error(errors, loc.to_vec(), "list_type", "Input should be a valid array", value);
        return None;
    };
    let before = errors.len();
    let out: Vec<String> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| string(item, at(loc, Loc::Index(i)), errors))
        .collect();
    if errors.len() > before {
        return None;
    }
    if out.is_empty() {
        error(
            errors,
            loc.to_vec(),
            "too_short",
            format!("{noun} should have at least 1 item after validation, not 0"),
            value,
        );
        return None;
    }
    Some(out)
}

/// `Schemata`: a string becomes a one-item list first.
fn schemata(value: &PyJson, loc: &[Loc], errors: &mut Vec<LineError>) -> Option<Vec<String>> {
    match value {
        PyJson::Str(_) => strings(&PyJson::List(vec![value.clone()]), loc, errors, "Value"),
        other => strings(other, loc, errors, "Value"),
    }
}

fn models<T>(
    value: Option<&PyJson>,
    loc: Vec<Loc>,
    errors: &mut Vec<LineError>,
    build: fn(&Obj<'_>, &[Loc], &mut Vec<LineError>) -> Option<T>,
) -> Option<Vec<T>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    let PyJson::List(items) = value else {
        error(errors, loc, "list_type", "Input should be a valid array", value);
        return None;
    };
    let mut out = Vec::new();
    let mut ok = true;
    for (i, item) in items.iter().enumerate() {
        match model(item, &at(&loc, Loc::Index(i)), errors, build) {
            Some(v) => out.push(v),
            None => ok = false,
        }
    }
    ok.then_some(out)
}

const ENTITY_FIELDS: Fields =
    &[("id", "id"), ("schema", "schemata"), ("names", "names"), ("optional", "optional")];

fn entity_fields(o: &Obj<'_>, loc: &[Loc], errors: &mut Vec<LineError>) -> Option<ExpectedEntity> {
    let before = errors.len();
    o.extras(ENTITY_FIELDS, loc, errors);
    let id = o.required("id", "id", loc, errors).and_then(|(k, v)| string(v, at(loc, field(k)), errors));
    let schemata = o
        .required("schema", "schemata", loc, errors)
        .and_then(|(k, v)| schemata(v, &at(loc, field(k)), errors));
    let names = o
        .required("names", "names", loc, errors)
        .and_then(|(k, v)| strings(v, &at(loc, field(k)), errors, "List"));
    let optional = boolean(o.get("optional", "optional"), at(loc, Loc::Field("optional".into())), errors);
    if errors.len() > before {
        return None;
    }
    Some(ExpectedEntity { id: id?, schemata: schemata?, names: names?, optional: optional? })
}

const RELATION_FIELDS: Fields =
    &[("schema", "schemata"), ("prop", "prop"), ("from", "from_"), ("to", "to"), ("optional", "optional")];

fn relation_fields(o: &Obj<'_>, loc: &[Loc], errors: &mut Vec<LineError>) -> Option<ExpectedRelation> {
    let before = errors.len();
    o.extras(RELATION_FIELDS, loc, errors);
    let schemata = o
        .required("schema", "schemata", loc, errors)
        .and_then(|(k, v)| schemata(v, &at(loc, field(k)), errors));
    let prop = optional_string(o.get("prop", "prop"), at(loc, Loc::Field("prop".into())), errors);
    let from =
        o.required("from", "from_", loc, errors).and_then(|(k, v)| string(v, at(loc, field(k)), errors));
    let to = o.required("to", "to", loc, errors).and_then(|(k, v)| string(v, at(loc, field(k)), errors));
    let optional = boolean(o.get("optional", "optional"), at(loc, Loc::Field("optional".into())), errors);
    if errors.len() > before {
        return None;
    }
    Some(ExpectedRelation { schemata: schemata?, prop: prop?, from: from?, to: to?, optional: optional? })
}

const DOC_FIELDS: Fields = &[
    ("doc", "doc"),
    ("origin", "origin"),
    ("source_url", "source_url"),
    ("original_name", "original_name"),
    ("entities", "entities"),
    ("relations", "relations"),
];

fn doc_fields(o: &Obj<'_>, loc: &[Loc], errors: &mut Vec<LineError>) -> Option<ExpectedDoc> {
    let before = errors.len();
    o.extras(DOC_FIELDS, loc, errors);
    let doc = o.required("doc", "doc", loc, errors).and_then(|(k, v)| string(v, at(loc, field(k)), errors));
    let origin = match o.get("origin", "origin") {
        None => Some("upload".to_owned()),
        Some(v) => match v.as_str() {
            Some(s) if ORIGINS.contains(&s) => Some(s.to_owned()),
            _ => {
                error(
                    errors,
                    at(loc, Loc::Field("origin".into())),
                    "literal_error",
                    "Input should be 'upload', 'capture', 'download', 'api' or 'derived'",
                    v,
                );
                None
            }
        },
    };
    let source_url =
        optional_string(o.get("source_url", "source_url"), at(loc, Loc::Field("source_url".into())), errors);
    let original_name = optional_string(
        o.get("original_name", "original_name"),
        at(loc, Loc::Field("original_name".into())),
        errors,
    );
    let entities =
        models(o.get("entities", "entities"), at(loc, Loc::Field("entities".into())), errors, entity_fields);
    let relations = models(
        o.get("relations", "relations"),
        at(loc, Loc::Field("relations".into())),
        errors,
        relation_fields,
    );
    if errors.len() > before {
        return None;
    }
    Some(ExpectedDoc {
        doc: doc?,
        origin: origin?,
        source_url: source_url?,
        original_name: original_name?,
        entities: entities?,
        relations: relations?,
    })
}
