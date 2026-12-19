//! The job input (`OverpassInput`), read as pydantic reads it in Python mode (`model_validate`):
//! fields in the model's order, each nested model's own fields in order and then the keys it doesn't
//! know (`extra="forbid"`), list bounds as pydantic-core checks them, and a model's own check only
//! when its fields passed.
//!
//! The constraint is a `NearFeature` (`{"kind": "near_feature", "value": …}`), the area a
//! `[west, south, east, north]` box or a GeoJSON `Polygon`, exactly one of the two.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use heimdall_adapter_sdk::pyjson::float_repr;
use heimdall_adapter_sdk::{AdapterInput, InputError, LocPart};
use heimdall_geoint_types::{FeatureFilter, NearFeatureValue, lax};
use serde_json::{Map, Value, json};

const STRING: &str = "Input should be a valid string";
const LIST: &str = "Input should be a valid list";
const DICT: &str = "Input should be a valid dictionary";
const EXTRA: &str = "Extra inputs are not permitted";
const REQUIRED: &str = "Field required";
const BBOX: &str = "Value error, bbox is [west, south, east, north] with west < east and south < north \
                    (split a box that crosses the antimeridian)";
const ONE_AREA: &str = "Value error, give either bbox or polygon";
const RING: &str = "Value error, a polygon ring needs at least 4 positions and must be closed";

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct OverpassInput {
    /// The `near_feature` constraint's value.
    pub constraint: NearFeatureValue,
    /// `[west, south, east, north]`, or None when a polygon is given.
    pub bbox: Option<[f64; 4]>,
    /// The polygon's rings (lon, lat[, alt] positions), or None when a box is given.
    pub polygon: Option<Vec<Vec<Vec<f64>>>>,
}

/// Collects errors in pydantic's order.
#[derive(Default)]
struct Errors(Vec<InputError>);

impl Errors {
    fn push(&mut self, loc: &[LocPart], msg: impl Into<String>) {
        self.0.push(InputError::new(loc.to_vec(), msg));
    }

    fn len(&self) -> usize {
        self.0.len()
    }
}

fn at(loc: &[LocPart], next: impl Into<LocPart>) -> Vec<LocPart> {
    let mut out = loc.to_vec();
    out.push(next.into());
    out
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "item" } else { "items" }
}

/// A model with `extra="forbid"`: the fields in order (missing required ones reported in place),
/// then the keys it doesn't know. Returns the object when it is one.
fn model<'v>(
    e: &mut Errors,
    loc: &[LocPart],
    value: &'v Value,
    class: &str,
    fields: &[(&str, bool)],
    mut check: impl FnMut(&mut Errors, &str, &[LocPart], &'v Value),
) -> Option<&'v Map<String, Value>> {
    let Value::Object(object) = value else {
        e.push(loc, format!("Input should be a valid dictionary or instance of {class}"));
        return None;
    };
    for (name, required) in fields {
        match object.get(*name) {
            Some(item) => check(e, name, &at(loc, *name), item),
            None if *required => e.push(&at(loc, *name), REQUIRED),
            None => {}
        }
    }
    for key in object.keys() {
        if !fields.iter().any(|(name, _)| name == key) {
            e.push(&at(loc, key.as_str()), EXTRA);
        }
    }
    Some(object)
}

/// A list with length bounds: one longer than its bound is refused before its items are read, a
/// short one after them. The items' values, when nothing failed.
fn list<T>(
    e: &mut Errors,
    loc: &[LocPart],
    value: &Value,
    (min, max): (usize, Option<usize>),
    mut item: impl FnMut(&mut Errors, &[LocPart], &Value) -> Option<T>,
) -> Option<Vec<T>> {
    let Value::Array(items) = value else {
        e.push(loc, LIST);
        return None;
    };
    if let Some(n) = max
        && items.len() > n
    {
        e.push(
            loc,
            format!("List should have at most {n} {} after validation, not {}", plural(n), items.len()),
        );
        return None;
    }
    let before = e.len();
    let values: Vec<Option<T>> = items.iter().enumerate().map(|(i, it)| item(e, &at(loc, i), it)).collect();
    if e.len() != before {
        return None;
    }
    if items.len() < min {
        e.push(
            loc,
            format!("List should have at least {min} {} after validation, not {}", plural(min), items.len()),
        );
        return None;
    }
    values.into_iter().collect()
}

fn float(e: &mut Errors, loc: &[LocPart], value: &Value) -> Option<f64> {
    match lax::float(value) {
        Ok(x) => Some(x),
        Err(msg) => {
            e.push(loc, msg);
            None
        }
    }
}

// ---------- the constraint ----------

fn tags(e: &mut Errors, loc: &[LocPart], value: &Value) -> Option<BTreeMap<String, Option<String>>> {
    let Value::Object(pairs) = value else {
        e.push(loc, DICT);
        return None;
    };
    let before = e.len();
    let mut out = BTreeMap::new();
    for (k, item) in pairs {
        match item {
            Value::Null => {
                out.insert(k.clone(), None);
            }
            Value::String(s) => {
                out.insert(k.clone(), Some(s.clone()));
            }
            _ => e.push(&at(loc, k.as_str()), STRING),
        }
    }
    if e.len() != before {
        return None;
    }
    let n = pairs.len();
    if n < 1 {
        e.push(loc, format!("Dictionary should have at least 1 item after validation, not {n}"));
        return None;
    }
    if n > 10 {
        e.push(loc, format!("Dictionary should have at most 10 items after validation, not {n}"));
        return None;
    }
    Some(out)
}

#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN fails `le` first, as in pydantic-core
fn distance(e: &mut Errors, loc: &[LocPart], value: &Value) -> Option<f64> {
    let x = float(e, loc, value)?;
    // pydantic-core checks `le` before `gt`.
    if !(x <= 50_000.0) {
        e.push(loc, "Input should be less than or equal to 50000");
        None
    } else if !(x > 0.0) {
        e.push(loc, "Input should be greater than 0");
        None
    } else {
        Some(x)
    }
}

/// `FeatureFilter` (or the first two fields of `NearFeatureValue`).
fn feature_fields(
    e: &mut Errors,
    loc: &[LocPart],
    value: &Value,
    class: &str,
    with_co_occurs: bool,
) -> Option<NearFeatureValue> {
    let fields: &[(&str, bool)] = if with_co_occurs {
        &[("tags", true), ("distance_m", false), ("co_occurs", false)]
    } else {
        &[("tags", true), ("distance_m", false)]
    };
    let before = e.len();
    let (mut t, mut d, mut co) = (None, Some(200.0), Some(Vec::new()));
    model(e, loc, value, class, fields, |e, name, loc, item| match name {
        "tags" => t = tags(e, loc, item),
        "distance_m" => d = distance(e, loc, item),
        _ => {
            co = list(e, loc, item, (0, Some(5)), |e, loc, f| {
                feature_fields(e, loc, f, "FeatureFilter", false)
                    .map(|f| FeatureFilter { tags: f.tags, distance_m: f.distance_m })
            });
        }
    })?;
    if e.len() != before {
        return None;
    }
    Some(NearFeatureValue { tags: t?, distance_m: d?, co_occurs: co? })
}

fn constraint(e: &mut Errors, loc: &[LocPart], value: &Value) -> Option<NearFeatureValue> {
    let before = e.len();
    let mut out = None;
    model(e, loc, value, "NearFeature", &[("kind", true), ("value", true)], |e, name, loc, item| {
        if name == "kind" {
            if item.as_str() != Some("near_feature") {
                e.push(loc, "Input should be 'near_feature'");
            }
        } else {
            out = feature_fields(e, loc, item, "NearFeatureValue", true);
        }
    })?;
    if e.len() != before { None } else { out }
}

// ---------- the area ----------

#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN is out of range, as in Python
fn bbox(e: &mut Errors, loc: &[LocPart], value: &Value) -> Option<[f64; 4]> {
    let values = list(e, loc, value, (4, Some(4)), float)?;
    let [west, south, east, north] = values[..] else { return None };
    if !(-180.0 <= west && west < east && east <= 180.0 && -90.0 <= south && south < north && north <= 90.0) {
        e.push(loc, BBOX);
        return None;
    }
    Some([west, south, east, north])
}

/// A Python list of floats as `repr` writes it: `[181.0, 0.0]`.
fn float_list_repr(values: &[f64]) -> String {
    let items: Vec<String> = values.iter().map(|x| float_repr(*x)).collect();
    format!("[{}]", items.join(", "))
}

fn check_ring(ring: &[Vec<f64>]) -> Result<(), String> {
    let closed = match (ring.first(), ring.last()) {
        (Some(a), Some(b)) => a.get(..2) == b.get(..2),
        _ => false,
    };
    if ring.len() < 4 || !closed {
        return Err(RING.to_owned());
    }
    for p in ring {
        match p[..] {
            [lon, lat, ..] if (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat) => {}
            _ => {
                return Err(format!("Value error, position out of range (lon, lat): {}", float_list_repr(p)));
            }
        }
    }
    Ok(())
}

fn polygon(e: &mut Errors, loc: &[LocPart], value: &Value) -> Option<Vec<Vec<Vec<f64>>>> {
    let before = e.len();
    let mut out = None;
    model(e, loc, value, "Polygon", &[("type", true), ("coordinates", true)], |e, name, loc, item| {
        if name == "type" {
            if item.as_str() != Some("Polygon") {
                e.push(loc, "Input should be 'Polygon'");
            }
        } else {
            let rings = list(e, loc, item, (1, Some(100)), |e, loc, ring| {
                list(e, loc, ring, (0, None), |e, loc, p| list(e, loc, p, (2, Some(3)), float))
            });
            if let Some(rings) = rings {
                match rings.iter().try_for_each(|r| check_ring(r)) {
                    Ok(()) => out = Some(rings),
                    Err(msg) => e.push(loc, msg),
                }
            }
        }
    })?;
    if e.len() != before { None } else { out }
}

impl AdapterInput for OverpassInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of OverpassInput",
            )]);
        };
        let mut e = Errors::default();
        let c = match object.get("constraint") {
            Some(v) => constraint(&mut e, &[LocPart::from("constraint")], v),
            None => {
                e.push(&[LocPart::from("constraint")], REQUIRED);
                None
            }
        };
        let b = match object.get("bbox") {
            None | Some(Value::Null) => None,
            Some(v) => Some(bbox(&mut e, &[LocPart::from("bbox")], v)),
        };
        let p = match object.get("polygon") {
            None | Some(Value::Null) => None,
            Some(v) => Some(polygon(&mut e, &[LocPart::from("polygon")], v)),
        };
        let (Some(constraint), true) = (c, e.0.is_empty()) else {
            return Err(e.0);
        };
        if b.is_some() == p.is_some() {
            return Err(vec![InputError::new(Vec::new(), ONE_AREA)]);
        }
        Ok(Self { constraint, bbox: b.flatten(), polygon: p.flatten() })
    }

    fn dump(&self) -> Option<Value> {
        let filter = |tags: &BTreeMap<String, Option<String>>, distance: f64| json!({"tags": tags, "distance_m": distance});
        let mut value = filter(&self.constraint.tags, self.constraint.distance_m);
        value["co_occurs"] = self
            .constraint
            .co_occurs
            .iter()
            .map(|f| filter(&f.tags, f.distance_m))
            .collect::<Vec<_>>()
            .into();
        Some(json!({
            "constraint": {"kind": "near_feature", "value": value},
            "bbox": self.bbox,
            "polygon": self.polygon.as_ref().map(|rings| json!({"type": "Polygon", "coordinates": rings})),
        }))
    }

    fn json_schema() -> Value {
        SCHEMA.clone()
    }
}

/// `OverpassInput.model_json_schema()`, as the generator wrote it from the reference.
static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the parity test reads it
    serde_json::from_str(include_str!("schema.json")).expect("schema.json is JSON")
});
