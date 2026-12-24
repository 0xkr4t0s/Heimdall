//! Request bodies read as the Python routes' pydantic models read them (`InvestigationIn`,
//! `InvestigationPatch`, `FeedbackIn`, `ClueIn`, `ClueDecision`, `CandidateIn`, `CandidateConfirm`,
//! `CandidateReject`, and `SolverFacts` inside a `tool_result` step).
//!
//! A body is checked twice. First here, field by field in each model's field order, with
//! pydantic's locations and messages, every error reported as FastAPI reports them (extra keys after
//! the fields, in the order sent; a model's own check only when its fields passed). Then, once the
//! body passed, the typed value is read with `heimdall-geoint-types`, whose readers give the values
//! the reference's models hold (normalised country codes, floats, defaults).

use crate::check;
use crate::pyval::{PyVal, float_repr};
use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use heimdall_adapter_sdk::pystr;
use heimdall_geoint_types::{CLUE_TYPES, PyDateTime, lax};
use heimdall_graph::routes::input::Tree;
use heimdall_http::body::{NOT_AN_OBJECT, RawBody};
use heimdall_http::params::{FIELD_REQUIRED, StrRule, Validator, literal_message};
use heimdall_http::problem::LocPart;
use heimdall_http::{Problem, pyjson};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

const STRING: &str = "Input should be a valid string";
const LIST: &str = "Input should be a valid list";
const DICT: &str = "Input should be a valid dictionary";
const EXTRA: &str = "Extra inputs are not permitted";
const SHA256_PATTERN: &str = "String should match pattern '^[0-9a-f]{64}$'";

/// The constraint kinds, in the reference's union order (its discriminator message lists them so).
const KINDS: [&str; 11] = [
    "country_in",
    "country_not_in",
    "within",
    "not_within",
    "lat_band",
    "biome",
    "near_feature",
    "sun",
    "driving_side",
    "time_range",
    "viewpoint",
];

/// The same document as a `serde_json::Value`, for the typed readers.
pub fn to_value(tree: &Tree) -> Value {
    match tree {
        Tree::Null => Value::Null,
        Tree::Bool(b) => Value::Bool(*b),
        Tree::Number(n) => Value::Number(n.clone()),
        Tree::String(s) => Value::String(s.clone()),
        Tree::Array(items) => Value::Array(items.iter().map(to_value).collect()),
        Tree::Object(pairs) => Value::Object(pairs.iter().map(|(k, v)| (k.clone(), to_value(v))).collect()),
    }
}

/// A `serde_json::Value` as a tree (its keys in the value's order).
pub fn from_value(value: &Value) -> Tree {
    match value {
        Value::Null => Tree::Null,
        Value::Bool(b) => Tree::Bool(*b),
        Value::Number(n) => Tree::Number(n.clone()),
        Value::String(s) => Tree::String(s.clone()),
        Value::Array(items) => Tree::Array(items.iter().map(from_value).collect()),
        Value::Object(map) => Tree::Object(map.iter().map(|(k, v)| (k.clone(), from_value(v))).collect()),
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
    /// The body's document, or `None` with FastAPI's error for a missing body (or JSON `null`).
    fn document(&self, v: &mut Validator) -> Option<&Tree> {
        match (&self.raw, &self.tree) {
            (RawBody::Missing | RawBody::Json(Value::Null), _) => {
                v.error(vec![key("body")], FIELD_REQUIRED);
                None
            }
            (RawBody::Json(_), Some(tree)) => Some(tree),
            _ => {
                v.error(vec![key("body")], NOT_AN_OBJECT);
                None
            }
        }
    }

    /// Checks the body against `check` (a model) and reads it as `T`.
    pub fn read<T: DeserializeOwned>(&self, check: Check) -> Result<(T, Tree), Problem> {
        let mut v = Validator::new();
        let Some(tree) = self.document(&mut v) else { return Err(finish(v)) };
        check(&mut v, &[key("body")], tree);
        if !v.is_ok() {
            return Err(finish(v));
        }
        let value = to_value(tree);
        match serde_json::from_value::<T>(value) {
            Ok(typed) => Ok((typed, tree.clone())),
            Err(err) => {
                // The checks above and the typed reader disagree: report what the reader found.
                v.error(vec![key("body")], err.to_string());
                Err(finish(v))
            }
        }
    }
}

fn finish(v: Validator) -> Problem {
    match v.finish() {
        Err(p) => p,
        Ok(()) => Problem::invalid(Vec::new()),
    }
}

/// A check of one value at a location.
pub type Check = fn(&mut Validator, &[LocPart], &Tree);

fn key(name: &str) -> LocPart {
    LocPart::from(name)
}

fn at(parts: &[LocPart], next: impl Into<LocPart>) -> Vec<LocPart> {
    let mut out = parts.to_vec();
    out.push(next.into());
    out
}

/// One field of a model: its name, whether it must be sent, and its check.
struct Field {
    name: &'static str,
    required: bool,
    check: Check,
}

const fn req(name: &'static str, check: Check) -> Field {
    Field { name, required: true, check }
}

const fn opt(name: &'static str, check: Check) -> Field {
    Field { name, required: false, check }
}

/// A model with `extra="forbid"`: the fields in order, then the keys it doesn't know. True when
/// nothing failed (the model's own check may run).
fn model(v: &mut Validator, loc: &[LocPart], value: &Tree, fields: &[Field]) -> bool {
    let Tree::Object(pairs) = value else {
        v.error(loc.to_vec(), NOT_AN_OBJECT);
        return false;
    };
    let before = v.errors().len();
    for f in fields {
        match pairs.iter().find(|(k, _)| k == f.name) {
            Some((_, item)) => (f.check)(v, &at(loc, f.name), item),
            None if f.required => v.error(at(loc, f.name), FIELD_REQUIRED),
            None => {}
        }
    }
    for (k, _) in pairs {
        if !fields.iter().any(|f| f.name == k) {
            v.error(at(loc, k.as_str()), EXTRA);
        }
    }
    v.errors().len() == before
}

/// The field's value when the model's fields all passed (for the model's own check).
fn field<'t>(value: &'t Tree, name: &str) -> Option<&'t Tree> {
    match value {
        Tree::Object(pairs) => pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v),
        _ => None,
    }
}

// ---------- scalars ----------

fn string(v: &mut Validator, loc: &[LocPart], value: &Tree, rule: &StrRule) -> Option<String> {
    let Tree::String(s) = value else {
        v.error(loc.to_vec(), STRING);
        return None;
    };
    if let Err(msg) = rule.check(s) {
        v.error(loc.to_vec(), msg);
        return None;
    }
    Some(s.clone())
}

fn sha256(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if let Some(s) = string(v, loc, value, &StrRule::any())
        && !(s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    {
        v.error(loc.to_vec(), SHA256_PATTERN);
    }
}

fn opt_sha256(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value != Tree::Null {
        sha256(v, loc, value);
    }
}

fn literal(v: &mut Validator, loc: &[LocPart], value: &Tree, choices: &[&str]) -> bool {
    match value {
        Tree::String(s) if choices.contains(&s.as_str()) => true,
        _ => {
            v.error(loc.to_vec(), literal_message(choices));
            false
        }
    }
}

/// Numeric bounds, written as pydantic writes them in its messages (whole numbers here).
#[derive(Clone, Copy, Default)]
struct Bounds {
    ge: Option<i64>,
    gt: Option<i64>,
    le: Option<i64>,
    lt: Option<i64>,
}

const fn ge_le(ge: i64, le: i64) -> Bounds {
    Bounds { ge: Some(ge), gt: None, le: Some(le), lt: None }
}

const fn gt_le(gt: i64, le: i64) -> Bounds {
    Bounds { ge: None, gt: Some(gt), le: Some(le), lt: None }
}

const fn ge_lt(ge: i64, lt: i64) -> Bounds {
    Bounds { ge: Some(ge), gt: None, le: None, lt: Some(lt) }
}

#[allow(clippy::cast_precision_loss)] // the bounds are small whole numbers
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN fails every bound, as it does in pydantic
fn bounded(v: &mut Validator, loc: &[LocPart], x: f64, b: Bounds) -> bool {
    // pydantic-core checks le, lt, ge, gt in that order; only NaN can fail two of them.
    let fail = if let Some(n) = b.le.filter(|n| !(x <= *n as f64)) {
        Some(format!("Input should be less than or equal to {n}"))
    } else if let Some(n) = b.lt.filter(|n| !(x < *n as f64)) {
        Some(format!("Input should be less than {n}"))
    } else if let Some(n) = b.ge.filter(|n| !(x >= *n as f64)) {
        Some(format!("Input should be greater than or equal to {n}"))
    } else {
        b.gt.filter(|n| !(x > *n as f64)).map(|n| format!("Input should be greater than {n}"))
    };
    match fail {
        Some(msg) => {
            v.error(loc.to_vec(), msg);
            false
        }
        None => true,
    }
}

fn float(v: &mut Validator, loc: &[LocPart], value: &Tree, b: Bounds) -> Option<f64> {
    match lax::float(&to_value(value)) {
        Ok(x) => bounded(v, loc, x, b).then_some(x),
        Err(msg) => {
            v.error(loc.to_vec(), msg);
            None
        }
    }
}

fn opt_float(v: &mut Validator, loc: &[LocPart], value: &Tree, b: Bounds) {
    if *value != Tree::Null {
        float(v, loc, value, b);
    }
}

#[allow(clippy::cast_precision_loss)] // compared as pydantic compares, in floats
fn int(v: &mut Validator, loc: &[LocPart], value: &Tree, b: Bounds) {
    match lax::int(&to_value(value)) {
        Ok(i) => {
            bounded(v, loc, i as f64, b);
        }
        Err(msg) => v.error(loc.to_vec(), msg),
    }
}

fn datetime(v: &mut Validator, loc: &[LocPart], value: &Tree) -> Option<PyDateTime> {
    match PyDateTime::from_value(&to_value(value)) {
        Ok(t) => Some(t),
        Err(msg) => {
            v.error(loc.to_vec(), msg);
            None
        }
    }
}

fn opt_datetime(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value != Tree::Null {
        datetime(v, loc, value);
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "item" } else { "items" }
}

/// A list with length bounds: one longer than its bound is refused before its items are read, a
/// short one after. True when nothing failed.
fn list(
    v: &mut Validator,
    loc: &[LocPart],
    value: &Tree,
    (min, max): (usize, Option<usize>),
    item: &dyn Fn(&mut Validator, &[LocPart], &Tree),
) -> bool {
    let Tree::Array(items) = value else {
        v.error(loc.to_vec(), LIST);
        return false;
    };
    if let Some(n) = max
        && items.len() > n
    {
        v.error(
            loc.to_vec(),
            format!("List should have at most {n} {} after validation, not {}", plural(n), items.len()),
        );
        return false;
    }
    let before = v.errors().len();
    for (i, it) in items.iter().enumerate() {
        item(v, &at(loc, i), it);
    }
    if v.errors().len() != before {
        return false;
    }
    if items.len() < min {
        v.error(
            loc.to_vec(),
            format!("List should have at least {min} {} after validation, not {}", plural(min), items.len()),
        );
        return false;
    }
    true
}

/// Floats of a list that passed its checks.
fn floats(value: &Tree) -> Vec<f64> {
    match value {
        Tree::Array(items) => items.iter().filter_map(|x| lax::float(&to_value(x)).ok()).collect(),
        _ => Vec::new(),
    }
}

/// A Python list of floats as `repr` writes it: `[181.0, 0.0]` (`inf`, `nan` as Python writes them).
fn float_list_repr(values: &[f64]) -> String {
    let items: Vec<String> = values.iter().map(|x| float_repr(*x)).collect();
    format!("[{}]", items.join(", "))
}

fn any_dict(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if !matches!(value, Tree::Object(_)) {
        v.error(loc.to_vec(), DICT);
    }
}

fn opt_any_dict(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value != Tree::Null {
        any_dict(v, loc, value);
    }
}

// ---------- GeoJSON ----------

fn check_position(p: &[f64]) -> Result<(), String> {
    match p {
        [lon, lat, ..] if (-180.0..=180.0).contains(lon) && (-90.0..=90.0).contains(lat) => Ok(()),
        _ => Err(format!("Value error, position out of range (lon, lat): {}", float_list_repr(p))),
    }
}

fn position(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    list(v, loc, value, (2, Some(3)), &|v, loc, x| {
        float(v, loc, x, Bounds::default());
    });
}

fn position_list(value: &Tree) -> Vec<Vec<f64>> {
    match value {
        Tree::Array(items) => items.iter().map(floats).collect(),
        _ => Vec::new(),
    }
}

fn check_ring(ring: &[Vec<f64>]) -> Result<(), String> {
    let closed = match (ring.first(), ring.last()) {
        (Some(a), Some(b)) => a.get(..2) == b.get(..2),
        _ => false,
    };
    if ring.len() < 4 || !closed {
        return Err("Value error, a polygon ring needs at least 4 positions and must be closed".to_owned());
    }
    ring.iter().try_for_each(|p| check_position(p))
}

fn rings(v: &mut Validator, loc: &[LocPart], value: &Tree, max: usize) -> Option<Vec<Vec<Vec<f64>>>> {
    let ok = list(v, loc, value, (1, Some(max)), &|v, loc, ring| {
        list(v, loc, ring, (0, None), &position);
    });
    let Tree::Array(items) = value else { return None };
    ok.then(|| items.iter().map(position_list).collect())
}

fn point(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("type", |v, l, t| {
                literal(v, l, t, &["Point"]);
            }),
            req("coordinates", checked_position),
        ],
    );
}

fn polygon_coordinates(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let before = v.errors().len();
    if let Some(rs) = rings(v, loc, value, 100)
        && v.errors().len() == before
        && let Err(msg) = rs.iter().try_for_each(|r| check_ring(r))
    {
        v.error(loc.to_vec(), msg);
    }
}

fn multipolygon_coordinates(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ok = list(v, loc, value, (1, Some(500)), &|v, loc, polygon| {
        list(v, loc, polygon, (0, None), &|v, loc, ring| {
            list(v, loc, ring, (0, None), &position);
        });
    });
    if !ok {
        return;
    }
    let Tree::Array(polygons) = value else { return };
    let all: Vec<Vec<Vec<Vec<f64>>>> = polygons
        .iter()
        .map(|p| match p {
            Tree::Array(rs) => rs.iter().map(position_list).collect(),
            _ => Vec::new(),
        })
        .collect();
    if let Err(msg) = all.iter().flatten().try_for_each(|r| check_ring(r)) {
        v.error(loc.to_vec(), msg);
    }
}

fn polygon(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("type", |v, l, t| {
                literal(v, l, t, &["Polygon"]);
            }),
            req("coordinates", polygon_coordinates),
        ],
    );
}

fn multipolygon(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("type", |v, l, t| {
                literal(v, l, t, &["MultiPolygon"]);
            }),
            req("coordinates", multipolygon_coordinates),
        ],
    );
}

/// A JSON value as the Python value `json.loads` gives.
fn py_value(value: &Tree) -> PyVal {
    match value {
        Tree::Null => PyVal::None,
        Tree::Bool(b) => PyVal::Bool(*b),
        Tree::Number(n) if n.is_f64() => PyVal::Float(n.as_f64().unwrap_or(f64::NAN)),
        Tree::Number(n) => PyVal::Int(n.to_string()),
        Tree::String(s) => PyVal::Str(s.clone()),
        Tree::Array(items) => PyVal::List(items.iter().map(py_value).collect()),
        Tree::Object(pairs) => {
            PyVal::Dict(pairs.iter().map(|(k, v)| (PyVal::Str(k.clone()), py_value(v))).collect())
        }
    }
}

/// A tagged union: the tag picks the model, whose errors sit under the tag's value.
fn tagged(v: &mut Validator, loc: &[LocPart], value: &Tree, tag: &str, members: &[(&str, Check)]) {
    let Tree::Object(pairs) = value else {
        v.error(loc.to_vec(), NOT_AN_OBJECT);
        return;
    };
    let found = pairs.iter().find(|(k, _)| k == tag).map(|(_, t)| t);
    let name = match found {
        None => {
            v.error(loc.to_vec(), format!("Unable to extract tag using discriminator '{tag}'"));
            return;
        }
        // pydantic prints the tag with `str()`: the text of a string, `repr()` of anything else.
        Some(other) => py_value(other).str(),
    };
    match members.iter().find(|(m, _)| *m == name) {
        Some((m, check)) => check(v, &at(loc, *m), value),
        None => {
            let expected: Vec<String> = members.iter().map(|(m, _)| format!("'{m}'")).collect();
            v.error(
                loc.to_vec(),
                format!(
                    "Input tag '{name}' found using '{tag}' does not match any of the expected tags: {}",
                    expected.join(", ")
                ),
            );
        }
    }
}

fn geometry(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    tagged(v, loc, value, "type", &[("Point", point), ("Polygon", polygon), ("MultiPolygon", multipolygon)]);
}

fn area(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    tagged(v, loc, value, "type", &[("Polygon", polygon), ("MultiPolygon", multipolygon)]);
}

// ---------- constraints ----------

fn country_codes(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ok = list(v, loc, value, (1, Some(260)), &|v, loc, x| {
        string(v, loc, x, &StrRule::any());
    });
    let Tree::Array(items) = value else { return };
    if !ok {
        return;
    }
    let codes: Vec<String> = items
        .iter()
        .filter_map(|x| match x {
            Tree::String(s) => Some(lax::py_strip(s).to_uppercase()),
            _ => None,
        })
        .collect();
    let bad: Vec<String> = codes
        .iter()
        .filter(|c| !(c.chars().count() == 2 && c.chars().all(|ch| ch.is_ascii_uppercase())))
        .map(|c| pystr::repr(c))
        .collect();
    if !bad.is_empty() {
        v.error(loc.to_vec(), format!("Value error, not ISO 3166-1 alpha-2 codes: [{}]", bad.join(", ")));
    }
}

fn lat_band(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ok = list(v, loc, value, (2, Some(2)), &|v, loc, x| {
        float(v, loc, x, Bounds::default());
    });
    if ok
        && let [lo, hi] = floats(value)[..]
        && !(-90.0 <= lo && lo <= hi && hi <= 90.0)
    {
        v.error(loc.to_vec(), "Value error, lat_band is [min, max] with -90 <= min <= max <= 90");
    }
}

fn biomes(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    list(v, loc, value, (1, Some(14)), &|v, loc, x| int(v, loc, x, ge_le(1, 14)));
}

fn tags(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let Tree::Object(pairs) = value else {
        v.error(loc.to_vec(), DICT);
        return;
    };
    let before = v.errors().len();
    for (k, item) in pairs {
        if *item != Tree::Null {
            string(v, &at(loc, k.as_str()), item, &StrRule::any());
        }
    }
    if v.errors().len() != before {
        return;
    }
    let n = pairs.len();
    if n < 1 {
        v.error(loc.to_vec(), format!("Dictionary should have at least 1 item after validation, not {n}"));
    } else if n > 10 {
        v.error(loc.to_vec(), format!("Dictionary should have at most 10 items after validation, not {n}"));
    }
}

fn distance(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    float(v, loc, value, gt_le(0, 50_000));
}

fn feature_filter(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(v, loc, value, &[req("tags", tags), opt("distance_m", distance)]);
}

fn near_feature_value(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("tags", tags),
            opt("distance_m", distance),
            opt("co_occurs", |v, l, t| {
                list(v, l, t, (0, Some(5)), &feature_filter);
            }),
        ],
    );
}

fn time_window(value: &Tree, from: &str, to: &str) -> (Option<PyDateTime>, Option<PyDateTime>) {
    let read = |name: &str| {
        field(value, name)
            .filter(|t| **t != Tree::Null)
            .and_then(|t| PyDateTime::from_value(&to_value(t)).ok())
    };
    (read(from), read(to))
}

fn sun_value(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ok = model(
        v,
        loc,
        value,
        &[
            req("azimuth_deg", |v, l, t| {
                float(v, l, t, ge_lt(0, 360));
            }),
            opt("elevation_deg", |v, l, t| opt_float(v, l, t, ge_le(-90, 90))),
            opt("tolerance_deg", |v, l, t| {
                float(v, l, t, gt_le(0, 90));
            }),
            opt("time_from", opt_datetime),
            opt("time_to", opt_datetime),
        ],
    );
    if ok
        && let (Some(a), Some(b)) = time_window(value, "time_from", "time_to")
        && a.utc() > b.utc()
    {
        v.error(loc.to_vec(), "Value error, sun: time_from is after time_to");
    }
}

fn time_range_value(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ok = model(v, loc, value, &[opt("earliest", opt_datetime), opt("latest", opt_datetime)]);
    if !ok {
        return;
    }
    match time_window(value, "earliest", "latest") {
        (None, None) => v.error(loc.to_vec(), "Value error, time_range needs earliest, latest or both"),
        (Some(a), Some(b)) if a.utc() > b.utc() => {
            v.error(loc.to_vec(), "Value error, time_range: earliest is after latest");
        }
        _ => {}
    }
}

fn checked_position(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let before = v.errors().len();
    position(v, loc, value);
    if v.errors().len() == before
        && let Err(msg) = check_position(&floats(value))
    {
        v.error(loc.to_vec(), msg);
    }
}

fn viewpoint_value(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("point", checked_position),
            req("heading_deg", |v, l, t| {
                float(v, l, t, ge_lt(0, 360));
            }),
            opt("tolerance_deg", |v, l, t| {
                float(v, l, t, gt_le(0, 180));
            }),
            opt("fov_deg", |v, l, t| opt_float(v, l, t, gt_le(0, 360))),
        ],
    );
}

macro_rules! constraint_model {
    ($name:ident, $kind:literal, $value:expr) => {
        fn $name(v: &mut Validator, loc: &[LocPart], value: &Tree) {
            model(
                v,
                loc,
                value,
                &[
                    req("kind", |v, l, t| {
                        literal(v, l, t, &[$kind]);
                    }),
                    req("value", $value),
                ],
            );
        }
    };
}

constraint_model!(country_in, "country_in", country_codes);
constraint_model!(country_not_in, "country_not_in", country_codes);
constraint_model!(within, "within", area);
constraint_model!(not_within, "not_within", area);
constraint_model!(lat_band_c, "lat_band", lat_band);
constraint_model!(biome_c, "biome", biomes);
constraint_model!(near_feature_c, "near_feature", near_feature_value);
constraint_model!(sun_c, "sun", sun_value);
constraint_model!(driving_side_c, "driving_side", |v, l, t| {
    literal(v, l, t, &["left", "right"]);
});
constraint_model!(time_range_c, "time_range", time_range_value);
constraint_model!(viewpoint_c, "viewpoint", viewpoint_value);

fn constraint(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let members: [(&str, Check); 11] = [
        (KINDS[0], country_in),
        (KINDS[1], country_not_in),
        (KINDS[2], within),
        (KINDS[3], not_within),
        (KINDS[4], lat_band_c),
        (KINDS[5], biome_c),
        (KINDS[6], near_feature_c),
        (KINDS[7], sun_c),
        (KINDS[8], driving_side_c),
        (KINDS[9], time_range_c),
        (KINDS[10], viewpoint_c),
    ];
    tagged(v, loc, value, "kind", &members);
}

fn constraints(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    list(v, loc, value, (0, Some(20)), &constraint);
}

fn opt_constraints(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value != Tree::Null {
        constraints(v, loc, value);
    }
}

fn bbox_items(v: &mut Validator, loc: &[LocPart], value: &Tree) -> bool {
    list(v, loc, value, (4, Some(4)), &|v, loc, x| {
        float(v, loc, x, ge_le(0, 1));
    })
}

fn bbox_checked(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value == Tree::Null {
        return;
    }
    if bbox_items(v, loc, value)
        && let [x0, y0, x1, y1] = floats(value)[..]
        && !(x0 < x1 && y0 < y1)
    {
        v.error(loc.to_vec(), "Value error, bbox is [x0, y0, x1, y1] normalised, with x0 < x1 and y0 < y1");
    }
}

fn clue_type(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    literal(v, loc, value, &CLUE_TYPES);
}

fn opt_clue_type(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value != Tree::Null {
        clue_type(v, loc, value);
    }
}

fn skill(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value == Tree::Null {
        return;
    }
    if let Some(s) = string(v, loc, value, &StrRule::any())
        && !heimdall_geoint_types::writes::is_skill_ref(&s)
    {
        v.error(loc.to_vec(), "Value error, skill is <skill-id>@<semver>, e.g. road-markings@1.0.0");
    }
}

fn str_max(v: &mut Validator, loc: &[LocPart], value: &Tree, max: usize) {
    string(v, loc, value, &StrRule::any().max_length(max));
}

fn unit(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    float(v, loc, value, ge_le(0, 1));
}

// ---------- the bodies ----------

fn budget(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("max_rounds", |v, l, t| int(v, l, t, ge_le(1, 100))),
            req("max_tool_calls", |v, l, t| int(v, l, t, ge_le(0, 500))),
            req("max_input_tokens", |v, l, t| int(v, l, t, ge_le(1000, 20_000_000))),
        ],
    );
}

fn opt_budget(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value != Tree::Null {
        budget(v, loc, value);
    }
}

fn opt_literal(v: &mut Validator, loc: &[LocPart], value: &Tree, choices: &[&str]) {
    if *value != Tree::Null {
        literal(v, loc, value, choices);
    }
}

/// `InvestigationIn`.
pub fn investigation_in(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("subject_sha256", sha256),
            opt("subject_kind", |v, l, t| opt_literal(v, l, t, &["image", "frame", "video"])),
            opt("title", |v, l, t| str_max(v, l, t, 300)),
            opt("mode", |v, l, t| {
                literal(v, l, t, &["step", "autopilot"]);
            }),
            opt("budget", opt_budget),
        ],
    );
}

/// `InvestigationPatch`.
pub fn investigation_patch(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            opt("title", |v, l, t| {
                if *t != Tree::Null {
                    string(v, l, t, &StrRule::any().min_length(1).max_length(300));
                }
            }),
            opt("mode", |v, l, t| opt_literal(v, l, t, &["step", "autopilot"])),
            opt("budget", opt_budget),
            opt("status", |v, l, t| opt_literal(v, l, t, &["open", "closed"])),
        ],
    );
}

/// `FeedbackIn`.
pub fn feedback_in(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[req("text", |v, l, t| {
            string(v, l, t, &StrRule::any().min_length(1).max_length(4000));
        })],
    );
}

/// `ClueIn`.
pub fn clue_in(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("type", clue_type),
            opt("value", any_dict),
            opt("summary", |v, l, t| str_max(v, l, t, 500)),
            opt("bbox", bbox_checked),
            opt("frame_sha256", opt_sha256),
            opt("confidence", unit),
            opt("constraints", constraints),
            opt("skill", skill),
            opt("evidence_sha256", opt_sha256),
        ],
    );
}

/// `ClueDecision` (its `bbox` has no order check of its own).
pub fn clue_decision(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("status", |v, l, t| {
                literal(v, l, t, &["accepted", "rejected"]);
            }),
            opt("type", opt_clue_type),
            opt("value", opt_any_dict),
            opt("summary", |v, l, t| {
                if *t != Tree::Null {
                    str_max(v, l, t, 500);
                }
            }),
            opt("bbox", |v, l, t| {
                if *t != Tree::Null {
                    bbox_items(v, l, t);
                }
            }),
            opt("confidence", |v, l, t| opt_float(v, l, t, ge_le(0, 1))),
            opt("constraints", opt_constraints),
        ],
    );
}

fn str_list(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    list(v, loc, value, (0, Some(100)), &|v, l, t| {
        string(v, l, t, &StrRule::any());
    });
}

/// `CandidateIn`.
pub fn candidate_in(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("geom", geometry),
            opt("radius_m", |v, l, t| opt_float(v, l, t, gt_le(0, 5_000_000))),
            opt("label", |v, l, t| str_max(v, l, t, 300)),
            opt("confidence", unit),
            opt("supports", str_list),
            opt("contradicts", str_list),
            opt("reasoning", |v, l, t| str_max(v, l, t, 4000)),
        ],
    );
}

/// `CandidateConfirm`.
pub fn candidate_confirm(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            opt("evidence_sha256", opt_sha256),
            opt("accuracy_m", |v, l, t| opt_float(v, l, t, gt_le(0, 5_000_000))),
            opt("label", |v, l, t| {
                if *t != Tree::Null {
                    str_max(v, l, t, 300);
                }
            }),
        ],
    );
}

/// `BundleConfirm`: confirming with a verification bundle ([`crate::bundle`]).
pub fn bundle_confirm(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            opt("accuracy_m", |v, l, t| opt_float(v, l, t, gt_le(0, 5_000_000))),
            opt("label", |v, l, t| {
                if *t != Tree::Null {
                    str_max(v, l, t, 300);
                }
            }),
            opt("subject_frame_sha256", opt_sha256),
            opt("subject_box", bbox_checked),
            opt("reference_sha256", opt_sha256),
            opt("reference_box", bbox_checked),
            opt("note", |v, l, t| str_max(v, l, t, 2000)),
        ],
    );
}

/// One region of a picture; unlike a clue's `bbox`, never null.
fn region(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    if *value == Tree::Null {
        v.error(loc.to_vec(), LIST);
    } else {
        bbox_checked(v, loc, value);
    }
}

fn regions(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let Tree::Object(pairs) = value else {
        v.error(loc.to_vec(), DICT);
        return;
    };
    if pairs.len() > check::MAX_REGIONS {
        v.error(
            loc.to_vec(),
            format!(
                "Dictionary should have at most {} items after validation, not {}",
                check::MAX_REGIONS,
                pairs.len()
            ),
        );
        return;
    }
    for (picture, value) in pairs {
        let loc = at(loc, picture.as_str());
        sha256(v, &loc, &Tree::String(picture.clone()));
        region(v, &loc, value);
    }
}

/// `CheckMarkIn`: what the operator marked for one clue of a place ([`crate::check`]).
pub fn mark_in(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            opt("verdict", |v, l, t| opt_literal(v, l, t, &check::VERDICTS)),
            opt("reference_sha256", opt_sha256),
            opt("regions", regions),
        ],
    );
}

/// `CandidateReject`.
pub fn candidate_reject(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(v, loc, value, &[opt("reason", |v, l, t| str_max(v, l, t, 2000))]);
}

fn points(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ok = list(v, loc, value, (0, Some(10_000)), &position);
    if ok && let Err(msg) = position_list(value).iter().try_for_each(|p| check_position(p)) {
        v.error(loc.to_vec(), msg);
    }
}

fn feature_hits(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    model(
        v,
        loc,
        value,
        &[
            req("value", near_feature_value),
            req("searched", area),
            opt("points", points),
            opt("truncated", |v, l, t| {
                if let Err(msg) = lax::boolean(&to_value(t)) {
                    v.error(l.to_vec(), msg);
                }
            }),
        ],
    );
}

/// Any string: an id.
fn id_text(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    string(v, loc, value, &StrRule::any());
}

fn contradiction(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let ids: Field = opt("clue_ids", |v, l, t| {
        list(v, l, t, (0, Some(100)), &id_text);
    });
    model(v, loc, value, &[ids, req("weight", unit)]);
}

/// What a challenge pass found against a candidate (GEO-024). The reference never had it.
fn challenge(v: &mut Validator, loc: &[LocPart], value: &Tree) {
    let found: Field = opt("contradictions", |v, l, t| {
        list(v, l, t, (0, Some(50)), &contradiction);
    });
    model(v, loc, value, &[req("candidate_id", id_text), found]);
}

/// `SolverFacts`: the first error's message, as `add_step` reports it, or `None` when it passes.
pub fn solver_facts_error(value: &Value) -> Option<String> {
    let mut v = Validator::new();
    model(
        &mut v,
        &[],
        &from_value(value),
        &[
            opt("near_feature", |v, l, t| {
                list(v, l, t, (0, Some(50)), &feature_hits);
            }),
            opt("challenges", |v, l, t| {
                list(v, l, t, (0, Some(50)), &challenge);
            }),
        ],
    );
    // `add_step` calls `SolverFacts.model_validate` without `from_attributes`, so a value that
    // is not an object names the model it should have been (a tagged union just wants a dict).
    v.errors().first().map(|e| match (e.msg.as_str(), e.loc.as_slice()) {
        (NOT_AN_OBJECT, []) => "Input should be a valid dictionary or instance of SolverFacts".to_owned(),
        (NOT_AN_OBJECT, [LocPart::Key(k), _]) if k == "challenges" => {
            "Input should be a valid dictionary or instance of Challenge".to_owned()
        }
        (NOT_AN_OBJECT, [_, _]) => "Input should be a valid dictionary or instance of FeatureHits".to_owned(),
        (NOT_AN_OBJECT, [_, _, LocPart::Key(k)]) if k == "value" => {
            "Input should be a valid dictionary or instance of NearFeatureValue".to_owned()
        }
        (NOT_AN_OBJECT, [_, _, LocPart::Key(k)]) if k == "searched" => DICT.to_owned(),
        (NOT_AN_OBJECT, [_, _, _, _, _]) => {
            "Input should be a valid dictionary or instance of FeatureFilter".to_owned()
        }
        _ => e.msg.clone(),
    })
}

/// A clue's stored fields with edits on top, checked as `ClueIn` (`decide_clue`'s merge). `Err`
/// when they don't pass; the reference raises there, which its API answers with a 500.
pub fn clue_merge_passes(merged: &Map<String, Value>) -> bool {
    let mut v = Validator::new();
    clue_in(&mut v, &[], &from_value(&Value::Object(merged.clone())));
    v.is_ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn errors(check: Check, text: &str) -> Vec<(String, String)> {
        let tree: Tree = serde_json::from_str(text).unwrap();
        let mut v = Validator::new();
        check(&mut v, &[key("body")], &tree);
        v.errors()
            .iter()
            .map(|e| {
                let loc: Vec<String> = e
                    .loc
                    .iter()
                    .map(|p| match p {
                        LocPart::Key(k) => k.clone(),
                        LocPart::Index(i) => i.to_string(),
                    })
                    .collect();
                (loc.join("."), e.msg.clone())
            })
            .collect()
    }

    #[test]
    fn errors_come_in_field_order_then_extra_keys_in_the_order_sent() {
        let got = errors(investigation_in, r#"{"zzz": 1, "mode": 1, "aaa": 2, "title": ["t"]}"#);
        let want = [
            ("body.subject_sha256", "Field required"),
            ("body.title", "Input should be a valid string"),
            ("body.mode", "Input should be 'step' or 'autopilot'"),
            ("body.zzz", "Extra inputs are not permitted"),
            ("body.aaa", "Extra inputs are not permitted"),
        ];
        assert_eq!(got, want.map(|(l, m)| (l.to_owned(), m.to_owned())));
    }

    #[test]
    fn constraint_errors_sit_under_their_kind_and_model_checks_wait_for_the_fields() {
        let got = errors(
            clue_in,
            r#"{"type": "text", "bbox": [0, 0, 1.5, 1], "constraints": [{"kind": "lat_band", "value": [60, 10]}, {"kind": "within", "value": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1]]]}}]}"#,
        );
        assert_eq!(got[0], ("body.bbox.2".to_owned(), "Input should be less than or equal to 1".to_owned()));
        assert_eq!(got[1].0, "body.constraints.0.lat_band.value");
        assert_eq!(got[2].0, "body.constraints.1.within.value.Polygon.coordinates");
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn solver_input_reports_its_first_error_and_a_merge_is_checked_as_clue_in() {
        assert_eq!(
            solver_facts_error(&serde_json::json!({"near_feature": [{}]})).as_deref(),
            Some("Field required")
        );
        assert_eq!(solver_facts_error(&serde_json::json!({"near_feature": []})), None);
        let merged = serde_json::json!({"type": "text", "bbox": [0.5, 0.5, 0.2, 0.9]});
        assert!(!clue_merge_passes(merged.as_object().unwrap()));
    }

    /// Found by the review's fuzz against pydantic.
    #[test]
    fn tags_nan_bounds_and_solver_models_print_as_pydantic_does() {
        let got = errors(
            clue_in,
            r#"{"type": "text", "constraints": [{"kind": ["sun"]}, {"kind": null}, {"kind": 1e300}]}"#,
        );
        let tag = |t: &str| {
            format!(
                "Input tag '{t}' found using 'kind' does not match any of the expected tags: 'country_in', 'country_not_in', 'within', 'not_within', 'lat_band', 'biome', 'near_feature', 'sun', 'driving_side', 'time_range', 'viewpoint'"
            )
        };
        assert_eq!(
            got.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>(),
            [tag("['sun']"), tag("None"), tag("1e+300")]
        );
        let got = errors(clue_in, r#"{"type": "text", "bbox": ["nan", 0, 1, 1], "confidence": "nan"}"#);
        assert_eq!(got[0].1, "Input should be less than or equal to 1");
        assert_eq!(got[1].1, "Input should be less than or equal to 1");
        let got = errors(candidate_in, r#"{"geom": {"type": "Point", "coordinates": [1, "-inf"]}}"#);
        assert_eq!(got[0].1, "Value error, position out of range (lon, lat): [1.0, -inf]");
        let first = |v: serde_json::Value| solver_facts_error(&v).unwrap();
        assert_eq!(
            first(serde_json::json!(5)),
            "Input should be a valid dictionary or instance of SolverFacts"
        );
        assert_eq!(
            first(serde_json::json!({"near_feature": [5]})),
            "Input should be a valid dictionary or instance of FeatureHits"
        );
        assert_eq!(
            first(serde_json::json!({"near_feature": [{"value": 5}]})),
            "Input should be a valid dictionary or instance of NearFeatureValue"
        );
        assert_eq!(
            first(serde_json::json!({"near_feature": [{"value": {"tags": {"a": null}, "co_occurs": [1]}}]})),
            "Input should be a valid dictionary or instance of FeatureFilter"
        );
        assert_eq!(
            first(serde_json::json!({"near_feature": [{"value": {"tags": {"a": null}}, "searched": 1}]})),
            "Input should be a valid dictionary"
        );
    }
}
