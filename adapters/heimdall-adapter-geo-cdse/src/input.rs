//! The job input. `mode` picks what it is: `search` lists scenes over an area between two dates,
//! `render` draws one of them. Every field is checked, with messages in the style the other
//! adapters use; keys the adapter doesn't know are ignored.

use heimdall_adapter_sdk::{AdapterInput, InputError, LocPart};
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime};

use crate::area::{Area, MAX_LAT, Rings};
use crate::scene::{Collection, Scene, Style};

const REQUIRED: &str = "Field required";
const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");

/// The most scenes one search returns.
pub const MAX_RESULTS: i64 = 200;
/// How far back a monitor's check looks. A scene can reach the catalogue days after it was taken.
pub const WATCH_DAYS: i64 = 30;
/// Sentinel Hub's coarsest pixel for these collections, metres.
const MAX_RESOLUTION_M: f64 = 1500.0;
/// The most positions a polygon may have.
const MAX_POSITIONS: usize = 1000;

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub enum CdseInput {
    Search(SearchInput),
    Render(RenderInput),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchInput {
    pub area: Area,
    pub collections: Vec<Collection>,
    pub date_from: Date,
    /// The last day, included.
    pub date_to: Date,
    /// Percent; optical scenes only.
    pub max_cloud: f64,
    pub max_results: i64,
    /// A monitor's check: the days are the last [`WATCH_DAYS`], whatever was given. Set by
    /// `heimdall-monitors`, so it isn't in the schema the forms are made from.
    pub watch: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderInput {
    pub area: Area,
    pub scene: Scene,
    /// None: true colour for optical scenes, a radar composite or grey for radar ones.
    pub style: Option<Style>,
    /// Ground metres per pixel; None: the scene's own, or coarser when the area is big.
    pub resolution_m: Option<f64>,
}

/// Reads one field; absent or null is `default`, or "Field required" without one.
pub(crate) fn field<T>(
    object: &Map<String, Value>,
    name: &str,
    default: Option<T>,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    match object.get(name) {
        None | Some(Value::Null) => {
            if default.is_none() {
                errors.push(InputError::at(name, REQUIRED));
            }
            default
        }
        Some(value) => read(value).map_err(|msg| errors.push(InputError::at(name, msg))).ok(),
    }
}

pub(crate) fn number(min: f64, max: f64) -> impl Fn(&Value) -> Result<f64, String> {
    move |value| match lax::float(value)? {
        x if x.is_nan() || x > max => Err(format!("Input should be less than or equal to {max}")),
        x if x < min => Err(format!("Input should be greater than or equal to {min}")),
        x => Ok(x),
    }
}

pub(crate) fn whole(min: i64, max: i64) -> impl Fn(&Value) -> Result<i64, String> {
    move |value| match lax::int(value)? {
        n if n > max => Err(format!("Input should be less than or equal to {max}")),
        n if n < min => Err(format!("Input should be greater than or equal to {min}")),
        n => Ok(n),
    }
}

fn choice<'v>(value: &'v Value, options: &[&str]) -> Result<&'v str, String> {
    value.as_str().filter(|text| options.contains(text)).ok_or_else(|| {
        let quoted: Vec<String> = options.iter().map(|o| format!("'{o}'")).collect();
        match quoted.split_last() {
            Some((last, [])) => format!("Input should be {last}"),
            Some((last, rest)) => format!("Input should be {} or {last}", rest.join(", ")),
            None => String::new(),
        }
    })
}

pub(crate) fn date(value: &Value) -> Result<Date, String> {
    let text = value.as_str().ok_or("Input should be a valid date in the format YYYY-MM-DD")?;
    Date::parse(text, DATE).map_err(|_| "Input should be a valid date in the format YYYY-MM-DD".to_owned())
}

pub(crate) fn style(value: &Value) -> Result<Style, String> {
    let name = choice(value, &Style::ALL.map(Style::as_str))?;
    Style::ALL.into_iter().find(|s| s.as_str() == name).ok_or_else(String::new)
}

pub(crate) fn scene(value: &Value) -> Result<Scene, String> {
    let text = value.as_str().ok_or("Input should be a valid string")?;
    Scene::parse(text).ok_or_else(|| {
        "Value error, not the name of a Sentinel-2 L2A or Sentinel-1 GRD scene (take the id a search returned)"
            .to_owned()
    })
}

pub(crate) fn bbox(value: &Value) -> Result<Area, String> {
    let shape = "Value error, bbox is [west, south, east, north] with west < east and south < north \
                 (split a box that crosses the antimeridian)";
    let items = value.as_array().ok_or("Input should be a valid list")?;
    let numbers = items.iter().map(lax::float).collect::<Result<Vec<f64>, String>>()?;
    let [w, s, e, n] = numbers[..] else { return Err(shape.to_owned()) };
    if -180.0 <= w && w < e && e <= 180.0 && -90.0 <= s && s < n && n <= 90.0 {
        Ok(Area::Bbox([w, s, e, n]))
    } else {
        Err(shape.to_owned())
    }
}

fn polygon(value: &Value) -> Result<Area, String> {
    let shape = || "Value error, polygon is a GeoJSON Polygon: {\"type\": \"Polygon\", \"coordinates\": [[[lon, lat], …]]}";
    if value.get("type").and_then(Value::as_str) != Some("Polygon") {
        return Err(shape().to_owned());
    }
    let rings: Vec<&Vec<Value>> = value
        .get("coordinates")
        .and_then(Value::as_array)
        .and_then(|rings| rings.iter().map(Value::as_array).collect())
        .ok_or_else(shape)?;
    if rings.is_empty() {
        return Err(shape().to_owned());
    }
    if rings.iter().map(|r| r.len()).sum::<usize>() > MAX_POSITIONS {
        return Err(format!("Value error, a polygon has at most {MAX_POSITIONS} positions"));
    }
    let mut out: Rings = Vec::with_capacity(rings.len());
    for ring in rings {
        let mut points = Vec::with_capacity(ring.len());
        for p in ring {
            let (lon, lat) = match p.as_array().map(Vec::as_slice) {
                Some([lon, lat] | [lon, lat, _]) => (lon.as_f64(), lat.as_f64()),
                _ => (None, None),
            };
            let (Some(lon), Some(lat)) = (lon, lat) else { return Err(shape().to_owned()) };
            if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
                return Err(format!("Value error, position out of range (lon, lat): [{lon}, {lat}]"));
            }
            points.push([lon, lat]);
        }
        if points.len() < 4 || points.first() != points.last() {
            return Err(
                "Value error, a polygon ring needs at least 4 positions and must be closed".to_owned()
            );
        }
        out.push(points);
    }
    let area = Area::Polygon(out);
    let [w, s, e, n] = area.bounds();
    if w < e && s < n { Ok(area) } else { Err("Value error, the polygon has no area".to_owned()) }
}

/// The area: exactly one of `bbox` and `polygon`.
fn area(object: &Map<String, Value>, errors: &mut Vec<InputError>) -> Option<Area> {
    let given = |name: &str| object.get(name).filter(|v| !v.is_null());
    let (name, read) = match (given("bbox"), given("polygon")) {
        (Some(value), None) => ("bbox", bbox(value)),
        (None, Some(value)) => ("polygon", polygon(value)),
        _ => {
            errors.push(InputError::new(Vec::new(), "Value error, give either bbox or polygon"));
            return None;
        }
    };
    read.map_err(|msg| errors.push(InputError::at(name, msg))).ok()
}

fn search(object: &Map<String, Value>) -> Result<SearchInput, Vec<InputError>> {
    let mut e = Vec::new();
    let area = area(object, &mut e);
    let collections = field(object, "satellite", Some(vec![Collection::Sentinel2]), &mut e, |v| {
        Ok(match choice(v, &["sentinel-2", "sentinel-1", "both"])? {
            "sentinel-1" => vec![Collection::Sentinel1],
            "both" => vec![Collection::Sentinel2, Collection::Sentinel1],
            _ => vec![Collection::Sentinel2],
        })
    });
    let watch = field(object, "watch", Some(false), &mut e, lax::boolean);
    let (date_from, date_to) = if watch == Some(true) {
        // Also when a stored check is read again: one that waited looks up to the day it runs.
        let today = OffsetDateTime::now_utc().date();
        (today.checked_sub(Duration::days(WATCH_DAYS)), Some(today))
    } else {
        (field(object, "date_from", None, &mut e, date), field(object, "date_to", None, &mut e, date))
    };
    if let (Some(from), Some(to)) = (date_from, date_to)
        && to < from
    {
        e.push(InputError::at("date_to", "Value error, date_to is before date_from"));
    }
    let max_cloud = field(object, "max_cloud", Some(30.0), &mut e, number(0.0, 100.0));
    let max_results = field(object, "max_results", Some(50), &mut e, whole(1, MAX_RESULTS));
    match (area, collections, date_from, date_to, max_cloud, max_results, watch) {
        (
            Some(area),
            Some(collections),
            Some(date_from),
            Some(date_to),
            Some(max_cloud),
            Some(max_results),
            Some(watch),
        ) if e.is_empty() => {
            Ok(SearchInput { area, collections, date_from, date_to, max_cloud, max_results, watch })
        }
        _ => Err(e),
    }
}

fn render(object: &Map<String, Value>) -> Result<RenderInput, Vec<InputError>> {
    let mut e = Vec::new();
    let area = area(object, &mut e);
    if let Some(area) = &area {
        let [_, south, _, north] = area.bounds();
        if south < -MAX_LAT || north > MAX_LAT {
            e.push(InputError::new(
                Vec::new(),
                format!("Value error, a render reaches from {MAX_LAT}° south to {MAX_LAT}° north"),
            ));
        }
    }
    let scene = field(object, "scene_id", None, &mut e, scene);
    let style = field(object, "style", Some(None), &mut e, |v| style(v).map(Some));
    if let (Some(scene), Some(Some(style))) = (&scene, style)
        && scene.evalscript(style).is_none()
    {
        let fitting: Vec<&str> =
            Style::ALL.into_iter().filter(|s| scene.evalscript(*s).is_some()).map(Style::as_str).collect();
        e.push(InputError::at(
            "style",
            format!("Value error, this scene can be drawn as {}", fitting.join(", ")),
        ));
    }
    let resolution_m =
        field(object, "resolution_m", Some(None), &mut e, |v| number(1.0, MAX_RESOLUTION_M)(v).map(Some));
    match (area, scene, style, resolution_m) {
        (Some(area), Some(scene), Some(style), Some(resolution_m)) if e.is_empty() => {
            Ok(RenderInput { area, scene, style, resolution_m })
        }
        _ => Err(e),
    }
}

fn dump_area(area: &Area) -> (Value, Value) {
    match area {
        Area::Bbox(b) => (json!(b), Value::Null),
        Area::Polygon(rings) => (Value::Null, json!({"type": "Polygon", "coordinates": rings})),
    }
}

pub(crate) fn dump_date(date: Date) -> String {
    date.format(DATE).unwrap_or_default()
}

impl AdapterInput for CdseInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of CdseInput",
            )]);
        };
        let mode = match object.get("mode") {
            None | Some(Value::Null) => "search",
            Some(value) => choice(value, &["search", "render"])
                .map_err(|msg| vec![InputError::new(vec![LocPart::from("mode")], msg)])?,
        };
        match mode {
            "render" if object.get("watch").is_some_and(|v| lax::boolean(v) == Ok(true)) => {
                Err(vec![InputError::at("mode", "Value error, a monitor searches; it can't draw a scene")])
            }
            "render" => render(object).map(CdseInput::Render),
            _ => search(object).map(CdseInput::Search),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(match self {
            CdseInput::Search(s) => {
                let (bbox, polygon) = dump_area(&s.area);
                let satellite = match s.collections[..] {
                    [Collection::Sentinel1] => "sentinel-1",
                    [Collection::Sentinel2] => "sentinel-2",
                    _ => "both",
                };
                let mut out = json!({
                    "mode": "search",
                    "bbox": bbox,
                    "polygon": polygon,
                    "satellite": satellite,
                    "date_from": dump_date(s.date_from),
                    "date_to": dump_date(s.date_to),
                    "max_cloud": s.max_cloud,
                    "max_results": s.max_results,
                });
                if s.watch {
                    out["watch"] = json!(true);
                }
                out
            }
            CdseInput::Render(r) => {
                let (bbox, polygon) = dump_area(&r.area);
                json!({
                    "mode": "render",
                    "bbox": bbox,
                    "polygon": polygon,
                    "scene_id": r.scene.id,
                    "style": r.style,
                    "resolution_m": r.resolution_m,
                })
            }
        })
    }

    fn json_schema() -> Value {
        let nullable = |schema: Value, title: &str, description: &str| json!({"anyOf": [schema, {"type": "null"}], "default": null, "title": title, "description": description});
        json!({
            "title": "CdseInput",
            "type": "object",
            "description": "Give either bbox or polygon. A search needs date_from and date_to; a render needs scene_id.",
            "properties": {
                "mode": {
                    "default": "search",
                    "enum": ["search", "render"],
                    "title": "Mode",
                    "type": "string",
                    "description": "search: list scenes over the area. render: draw one scene over the area",
                },
                "bbox": nullable(
                    json!({"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4}),
                    "Box",
                    "[west, south, east, north] in degrees",
                ),
                "polygon": nullable(
                    json!({
                        "type": "object",
                        "properties": {
                            "type": {"const": "Polygon", "type": "string"},
                            "coordinates": {
                                "type": "array",
                                "items": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}},
                            },
                        },
                        "required": ["type", "coordinates"],
                    }),
                    "Polygon",
                    "GeoJSON; a render draws the box around it",
                ),
                "satellite": {
                    "default": "sentinel-2",
                    "enum": ["sentinel-2", "sentinel-1", "both"],
                    "title": "Satellite",
                    "type": "string",
                    "description": "Search: sentinel-2 is optical, sentinel-1 is radar (sees through cloud and at night)",
                },
                "date_from": nullable(json!({"type": "string", "format": "date"}), "From", "Search: first day (UTC)"),
                "date_to": nullable(json!({"type": "string", "format": "date"}), "To", "Search: last day (UTC), included"),
                "max_cloud": {
                    "default": 30,
                    "minimum": 0,
                    "maximum": 100,
                    "title": "Most cloud, %",
                    "type": "number",
                    "description": "Search: of the whole scene, not of the area; optical scenes only",
                },
                "max_results": {
                    "default": 50,
                    "minimum": 1,
                    "maximum": MAX_RESULTS,
                    "title": "Most scenes",
                    "type": "integer",
                    "description": "Search: per satellite, newest first",
                },
                "scene_id": nullable(json!({"type": "string"}), "Scene", "Render: the id a search returned"),
                "style": nullable(
                    json!({"type": "string", "enum": Style::ALL}),
                    "Style",
                    "Render: true_color, false_color (plants red) or swir (fires, burnt ground) for sentinel-2; radar or radar_gray for sentinel-1",
                ),
                "resolution_m": nullable(
                    json!({"type": "number", "minimum": 1, "maximum": MAX_RESOLUTION_M}),
                    "Metres per pixel",
                    "Render: default the scene's own (10 m for most), coarser for a big area",
                ),
            },
        })
    }
}
