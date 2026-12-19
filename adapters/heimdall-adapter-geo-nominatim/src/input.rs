//! The job input (`NominatimInput`), read as pydantic reads it in Python mode (`model_validate`):
//! fields in the model's order, each with its type, its bounds and then its own validator, keys the
//! model doesn't know ignored, and the model's own check (forward or reverse) only when every field
//! passed.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use heimdall_adapter_sdk::{AdapterInput, InputError, LocPart, pystr};
use heimdall_geoint_types::lax;
use regex::Regex;
use serde_json::{Value, json};

const STRING: &str = "Input should be a valid string";
const LIST: &str = "Input should be a valid list";
const LANGUAGE: &str = r"^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})?(,[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})?)*$";
const VIEWBOX: &str = "Value error, viewbox is [west, south, east, north] with west < east and south < north";
const BOTH: &str = "Value error, reverse geocoding needs both latitude and longitude";
const EITHER: &str = "Value error, give either a query (forward) or latitude and longitude (reverse)";

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct NominatimInput {
    /// Forward geocoding: the place name, whitespace collapsed.
    pub query: Option<String>,
    /// Reverse geocoding.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// ISO 3166-1 alpha-2, lower case, sorted, each once (forward only).
    pub country_codes: Vec<String>,
    /// `[west, south, east, north]`; only places inside it (forward only).
    pub viewbox: Option<[f64; 4]>,
    pub limit: i64,
    /// Reverse: 3 country … 18 building.
    pub zoom: i64,
    /// Preferred name languages, e.g. `en` or `pl,en`.
    pub language: Option<String>,
}

impl NominatimInput {
    /// Reverse geocoding (a point to an address), the reference's `reverse` property.
    pub fn reverse(&self) -> bool {
        self.query.is_none()
    }
}

/// Collects errors in pydantic's order.
#[derive(Default)]
struct Errors(Vec<InputError>);

impl Errors {
    fn push(&mut self, loc: &[LocPart], msg: impl Into<String>) {
        self.0.push(InputError::new(loc.to_vec(), msg));
    }

    /// Runs `check`, keeping its value or its error.
    fn field<T>(
        &mut self,
        name: &str,
        check: impl FnOnce(&mut Self, &[LocPart]) -> Result<T, String>,
    ) -> Option<T> {
        let loc = [LocPart::from(name)];
        match check(self, &loc) {
            Ok(v) => Some(v),
            Err(msg) => {
                if !msg.is_empty() {
                    self.push(&loc, msg);
                }
                None
            }
        }
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "item" } else { "items" }
}

fn chars(n: usize) -> &'static str {
    if n == 1 { "character" } else { "characters" }
}

/// A `str` with length bounds (code points), as pydantic-core checks them.
fn string(value: &Value, min: usize, max: usize) -> Result<&str, String> {
    let Value::String(s) = value else { return Err(STRING.to_owned()) };
    let n = pystr::len(s);
    if n < min {
        return Err(format!("String should have at least {min} {}", chars(min)));
    }
    if n > max {
        return Err(format!("String should have at most {max} {}", chars(max)));
    }
    Ok(s)
}

/// A float with `ge`/`le` bounds; pydantic-core checks `le` first, so NaN fails it.
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN fails `le`, as in pydantic-core
fn bounded_float(value: &Value, bound: i64) -> Result<f64, String> {
    let x = lax::float(value)?;
    #[allow(clippy::cast_precision_loss)] // small bounds
    let b = bound as f64;
    if !(x <= b) {
        return Err(format!("Input should be less than or equal to {bound}"));
    }
    if !(x >= -b) {
        return Err(format!("Input should be greater than or equal to -{bound}"));
    }
    Ok(x)
}

/// An int field's value: an `i64`, or a whole number past it (Python's ints have no bound, so the
/// field's own bounds refuse it), with its sign.
enum Int {
    Small(i64),
    Big { negative: bool },
}

fn int(value: &Value) -> Result<Int, String> {
    static WHOLE: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(r"^[+-]?[0-9]+(_[0-9]+)*(\.0+)?$").unwrap()
    });
    match value {
        Value::Number(n) if n.as_i64().is_none() && n.is_u64() => Ok(Int::Big { negative: false }),
        Value::String(s) => match lax::int(value) {
            Ok(i) => Ok(Int::Small(i)),
            Err(e) => {
                let text = lax::py_strip(s);
                if WHOLE.is_match(text) { Ok(Int::Big { negative: text.starts_with('-') }) } else { Err(e) }
            }
        },
        _ => lax::int(value).map(Int::Small),
    }
}

fn bounded_int(value: &Value, min: i64, max: i64) -> Result<i64, String> {
    let ge = || format!("Input should be greater than or equal to {min}");
    let le = || format!("Input should be less than or equal to {max}");
    match int(value)? {
        Int::Big { negative: true } => Err(ge()),
        Int::Big { negative: false } => Err(le()),
        Int::Small(i) if i < min => Err(ge()),
        Int::Small(i) if i > max => Err(le()),
        Int::Small(i) => Ok(i),
    }
}

/// A list with length bounds: one longer than its bound is refused before its items are read, a
/// short one after them. An empty error means the items' errors are already pushed.
fn list<'v, T>(
    e: &mut Errors,
    loc: &[LocPart],
    value: &'v Value,
    (min, max): (usize, usize),
    mut item: impl FnMut(&'v Value) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let Value::Array(items) = value else { return Err(LIST.to_owned()) };
    if items.len() > max {
        return Err(format!(
            "List should have at most {max} {} after validation, not {}",
            plural(max),
            items.len()
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    let mut failed = false;
    for (i, it) in items.iter().enumerate() {
        match item(it) {
            Ok(v) => out.push(v),
            Err(msg) => {
                let mut at = loc.to_vec();
                at.push(LocPart::from(i));
                e.push(&at, msg);
                failed = true;
            }
        }
    }
    if failed {
        return Err(String::new());
    }
    if items.len() < min {
        return Err(format!(
            "List should have at least {min} {} after validation, not {}",
            plural(min),
            items.len()
        ));
    }
    Ok(out)
}

/// `" ".join(v.split())`, and an empty result refused.
fn query(value: &Value) -> Result<String, String> {
    let s = string(value, 1, 300)?;
    let words: Vec<&str> = s.split(pystr::is_space).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Err("Value error, query is empty".to_owned());
    }
    Ok(words.join(" "))
}

/// A list of strings as `repr` writes it.
fn str_list_repr(items: &[String]) -> String {
    let items: Vec<String> = items.iter().map(|s| pystr::repr(s)).collect();
    format!("[{}]", items.join(", "))
}

/// `sorted({c.strip().lower() for c in v})`, each a two-letter ASCII code.
fn codes(raw: Vec<&str>) -> Result<Vec<String>, String> {
    let out: Vec<String> =
        raw.iter().map(|c| pystr::strip(c).to_lowercase()).collect::<BTreeSet<_>>().into_iter().collect();
    let bad: Vec<String> = out
        .iter()
        .filter(|c| pystr::len(c) != 2 || !c.chars().all(|ch| ch.is_ascii_alphabetic()))
        .cloned()
        .collect();
    if !bad.is_empty() {
        return Err(format!("Value error, not ISO 3166-1 alpha-2 codes: {}", str_list_repr(&bad)));
    }
    Ok(out)
}

#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN is out of range, as in Python
fn viewbox(values: &[f64]) -> Result<[f64; 4], String> {
    let [west, south, east, north] = values[..] else { return Err(VIEWBOX.to_owned()) };
    if !(-180.0 <= west && west < east && east <= 180.0 && -90.0 <= south && south < north && north <= 90.0) {
        return Err(VIEWBOX.to_owned());
    }
    Ok([west, south, east, north])
}

fn language(value: &Value) -> Result<String, String> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(LANGUAGE).unwrap()
    });
    let s = string(value, 0, 40)?;
    if !PATTERN.is_match(s) {
        return Err(format!("String should match pattern '{LANGUAGE}'"));
    }
    Ok(s.to_owned())
}

/// A field that may be `None`: absent or null is None.
fn nullable<'v>(object: &'v serde_json::Map<String, Value>, name: &str) -> Option<&'v Value> {
    object.get(name).filter(|v| !v.is_null())
}

impl AdapterInput for NominatimInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of NominatimInput",
            )]);
        };
        let mut e = Errors::default();
        let q = match nullable(object, "query") {
            None => Some(None),
            Some(v) => e.field("query", |_, _| query(v)).map(Some),
        };
        let lat = match nullable(object, "latitude") {
            None => Some(None),
            Some(v) => e.field("latitude", |_, _| bounded_float(v, 90)).map(Some),
        };
        let lon = match nullable(object, "longitude") {
            None => Some(None),
            Some(v) => e.field("longitude", |_, _| bounded_float(v, 180)).map(Some),
        };
        let cc = match object.get("country_codes") {
            None => Some(Vec::new()),
            Some(v) => e.field("country_codes", |e, loc| {
                let raw = list(e, loc, v, (0, 50), |it| it.as_str().ok_or_else(|| STRING.to_owned()))?;
                codes(raw)
            }),
        };
        let vb = match nullable(object, "viewbox") {
            None => Some(None),
            Some(v) => e
                .field("viewbox", |e, loc| {
                    let values = list(e, loc, v, (4, 4), lax::float)?;
                    viewbox(&values)
                })
                .map(Some),
        };
        let limit = match object.get("limit") {
            None => Some(10),
            Some(v) => e.field("limit", |_, _| bounded_int(v, 1, 40)),
        };
        let zoom = match object.get("zoom") {
            None => Some(18),
            Some(v) => e.field("zoom", |_, _| bounded_int(v, 3, 18)),
        };
        let lang = match nullable(object, "language") {
            None => Some(None),
            Some(v) => e.field("language", |_, _| language(v)).map(Some),
        };
        let (
            Some(query),
            Some(latitude),
            Some(longitude),
            Some(country_codes),
            Some(viewbox),
            Some(limit),
            Some(zoom),
            Some(language),
            true,
        ) = (q, lat, lon, cc, vb, limit, zoom, lang, e.0.is_empty())
        else {
            return Err(e.0);
        };
        if latitude.is_some() != longitude.is_some() {
            return Err(vec![InputError::new(Vec::new(), BOTH)]);
        }
        if query.is_some() == latitude.is_some() {
            return Err(vec![InputError::new(Vec::new(), EITHER)]);
        }
        Ok(Self { query, latitude, longitude, country_codes, viewbox, limit, zoom, language })
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({
            "query": self.query,
            "latitude": self.latitude,
            "longitude": self.longitude,
            "country_codes": self.country_codes,
            "viewbox": self.viewbox,
            "limit": self.limit,
            "zoom": self.zoom,
            "language": self.language,
        }))
    }

    fn json_schema() -> Value {
        SCHEMA.clone()
    }
}

/// `NominatimInput.model_json_schema()`, as the generator wrote it from the reference.
static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the parity test reads it
    serde_json::from_str(include_str!("schema.json")).expect("schema.json is JSON")
});
