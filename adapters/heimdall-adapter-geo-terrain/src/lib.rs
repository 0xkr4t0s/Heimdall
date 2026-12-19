//! `geo_terrain` (MG.12b, GEO-028, 13 §6.3, card A16): the skyline a viewpoint sees, from elevation
//! tiles. Port of `backend/heimdall/adapters/geo_terrain/`.
//!
//! For each viewpoint (a point, and a heading and field of view, or the full circle when the heading
//! is unknown) it works out the skyline from a digital elevation model and captures the rendered view
//! as evidence; the result carries the skyline as a profile (azimuth, elevation angle, distance and
//! height of the skyline point). Given a skyline traced on the picture, it also says how well that
//! trace lies on each viewpoint's skyline and ranks the viewpoints, so a `mountain_skyline` clue can
//! be tested against candidates and a `viewpoint` constraint (point and heading) derived from the best.
//!
//! Elevation tiles come only through `ctx.map_tile`, from an imagery source whose `encoding` is
//! `terrarium` or `mapbox`: the worker's tile service, its disk cache, its egress route and its rate
//! limit. Nothing is emitted to the graph, and no case media is involved.
//!
//! The geometry is in [`skyline`], the drawing in [`render`]. Limits to know: the model is bare earth
//! (no buildings or trees), and its ground resolution falls as `max_distance_km` grows, because a view
//! is drawn from at most `max_tiles` tiles; nearby relief needs a short range.

pub mod input;
pub mod npy;
pub mod render;
pub mod skyline;

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, MapTile};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, cancelled, emit_result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use input::{TerrainInput, Viewpoint};
use skyline::{Fit, FitOptions, Heights, Horizon};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// What the evidence's `transform` names as the tool: this crate, which draws the view (the
/// reference names numpy and Pillow and their versions).
pub const TOOL: &str = "heimdall-adapter-geo-terrain";
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Rays per view, and the rendered image's width.
pub const MAX_COLUMNS: i64 = 2048;
/// The profile in the result is thinned to about this many points.
pub const PROFILE_POINTS: usize = 360;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_terrain's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoTerrain {
    GeoTerrain
}

/// How well a traced skyline fits one viewpoint's skyline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceMatch {
    /// 1 = the viewpoint whose skyline the trace fits best.
    pub rank: i64,
    /// How far the trace lies from the skyline, after removing the vertical offset.
    pub rmse_deg: f64,
    /// 0..1; 0 when the trace has no relief to match.
    pub score: f64,
    /// The camera heading that fits best.
    pub heading: f64,
    /// Roughly the camera's pitch.
    pub vertical_offset_deg: f64,
    pub fov: f64,
}

/// One point of the profile: azimuth, elevation angle, distance m and height m (the last two whole,
/// as Python's `round()` gives them, and floats again in the result model).
pub type ProfilePoint = (f64, f64, f64, f64);

/// The run's result: one viewpoint's skyline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skyline {
    /// Position in the input's viewpoints.
    pub index: i64,
    pub label: Option<String>,
    pub latitude: f64,
    pub longitude: f64,
    pub heading: Option<f64>,
    /// The view's left edge and width, degrees.
    pub az_left: f64,
    pub az_span: f64,
    /// Terrain height at the viewpoint.
    pub ground_m: f64,
    /// Eye height above sea level.
    pub eye_m: f64,
    pub source: String,
    pub zoom: i64,
    /// Ground size of an elevation pixel at the viewpoint.
    pub resolution_m: f64,
    pub tiles: i64,
    /// Tiles the source doesn't have (taken as sea level).
    pub missing: i64,
    /// The rendered view (PNG evidence).
    pub sha256: String,
    pub width: i64,
    pub height: i64,
    /// Elevation angle at the view's top and bottom rows.
    pub el_top: f64,
    pub el_bottom: f64,
    pub max_elevation_deg: f64,
    pub max_elevation_azimuth: f64,
    /// Left to right.
    pub profile: Vec<ProfilePoint>,
    #[serde(rename = "match")]
    pub match_: Option<TraceMatch>,
}

/// The trace checks the reference makes before any tile is asked for.
pub fn check_trace(trace: &[[f64; 2]]) -> Result<(), AdapterError> {
    if !trace.iter().all(|p| p.iter().all(|v| (0.0..=1.0).contains(v))) {
        return Err(AdapterError::invalid_input("trace points are [x, y] with each between 0 and 1"));
    }
    let xs: Vec<f64> = trace.iter().map(|p| p[0]).collect();
    let lo = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if hi - lo < 0.1 {
        return Err(AdapterError::invalid_input(
            "the traced skyline must span at least a tenth of the picture's width",
        ));
    }
    let mut distinct: Vec<f64> = Vec::new();
    for x in xs {
        if !distinct.contains(&x) {
            distinct.push(x);
        }
    }
    if distinct.len() < 3 {
        return Err(AdapterError::invalid_input(
            "the traced skyline needs at least three points with different x",
        ));
    }
    Ok(())
}

/// The view's left edge and width: the field of view around the heading, widened by the tolerances
/// when a trace is to be slid along it; the full circle when the heading is unknown.
pub fn view_span(heading: Option<f64>, input: &TerrainInput) -> (f64, f64) {
    let mut span = input.fov;
    if input.trace.is_some() {
        span = input.fov * (1.0 + input.fov_tolerance) + 2.0 * input.heading_tolerance;
    }
    match heading {
        Some(h) if span < 360.0 => (npy::rem(h - span / 2.0, 360.0), span),
        _ => (0.0, 360.0),
    }
}

/// About `points` evenly spaced rays; azimuths count on from the left edge (so they may pass 360).
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn thin_profile(h: &Horizon, az_left: f64, points: usize) -> Vec<ProfilePoint> {
    let n = h.azimuths.len();
    let mut idx: Vec<usize> = npy::linspace(0.0, (n - 1) as f64, points.min(n))
        .iter()
        .map(|v| v.round_ties_even() as usize)
        .collect();
    idx.sort_unstable();
    idx.dedup();
    idx.into_iter()
        .map(|i| {
            let unwrapped = az_left + npy::rem(h.azimuths[i] - az_left, 360.0);
            (
                npy::round(unwrapped, 2),
                npy::round(h.elevation[i], 3),
                h.distance[i].round_ties_even(),
                h.height[i].round_ties_even(),
            )
        })
        .collect()
}

/// Python's `int(value)` for a config value. Anything `int()` refuses is the reference's unexpected
/// exception, as `"<Type>: <message>"`.
pub fn py_int(value: &Value) -> Result<i64, String> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.is_nan() {
                    Err("ValueError: cannot convert float NaN to integer".to_owned())
                } else if f.is_infinite() {
                    Err("OverflowError: cannot convert float infinity to integer".to_owned())
                } else {
                    #[allow(clippy::cast_possible_truncation)]
                    Ok(f.trunc() as i64)
                }
            }
        }
        Value::String(text) => {
            let stripped = text.trim_matches(char::is_whitespace);
            let unsigned = stripped.strip_prefix(['+', '-']).unwrap_or(stripped);
            let digits_ok = !unsigned.is_empty()
                && !unsigned.starts_with('_')
                && !unsigned.ends_with('_')
                && !unsigned.contains("__")
                && unsigned.chars().all(|c| c.is_ascii_digit() || c == '_');
            let parsed = digits_ok.then(|| stripped.replace('_', "").parse::<i64>().ok()).flatten();
            parsed.ok_or_else(|| {
                format!(
                    "ValueError: invalid literal for int() with base 10: {}",
                    heimdall_adapter_sdk::pystr::repr(text)
                )
            })
        }
        other => Err(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{}'",
            py_type(other)
        )),
    }
}

/// Python's `float(value)` for a config value.
pub fn py_float(value: &Value) -> Result<f64, String> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => heimdall_adapter_sdk::pyfloat::parse(text).ok_or_else(|| {
            format!(
                "ValueError: could not convert string to float: {}",
                heimdall_adapter_sdk::pystr::repr(text)
            )
        }),
        other => Err(format!(
            "TypeError: float() argument must be a string or a real number, not '{}'",
            py_type(other)
        )),
    }
}

fn py_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python's `str(value)` for a config value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) if n.is_f64() => {
            heimdall_core::canonical::py_float_repr(n.as_f64().unwrap_or(f64::NAN))
        }
        Value::Number(n) => n.to_string(),
        Value::String(text) => heimdall_adapter_sdk::pystr::repr(text),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", heimdall_adapter_sdk::pystr::repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The reference raises an exception it doesn't catch: the runner records it as `InternalError`
/// with this message, which is what a panic in an adapter task stands for (`heimdall-jobs`).
#[allow(clippy::panic)]
fn crash(message: String) -> ! {
    panic!("{message}")
}

/// `cfg.get(key, default)`.
fn cfg(config: &Map<String, Value>, key: &str, default: Value) -> Value {
    config.get(key).cloned().unwrap_or(default)
}

struct Scene {
    index: usize,
    vp: Viewpoint,
    az_left: f64,
    az_span: f64,
    zoom: i64,
    resolution_m: f64,
    tiles: Vec<MapTile>,
    missing: i64,
    horizon: Horizon,
    fit: Option<Fit>,
    rank: Option<i64>,
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoTerrain;

/// Runs blocking maths off the async threads, as the reference's `asyncio.to_thread`.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()))
}

#[async_trait]
impl Adapter for GeoTerrain {
    type Input = TerrainInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    #[allow(
        clippy::too_many_lines,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    async fn run(&self, ctx: &dyn RunContext, input: TerrainInput) -> Result<RunSummary, AdapterError> {
        let config = ctx.config().clone();
        let max_viewpoints = cfg(&config, "max_viewpoints", json!(8));
        if input.viewpoints.len() as i64 > py_int(&max_viewpoints).unwrap_or_else(|m| crash(m)) {
            return Err(AdapterError::invalid_input(format!(
                "at most {} viewpoints per run",
                py_str(&max_viewpoints)
            )));
        }
        let max_distance = cfg(&config, "max_distance_km", json!(200));
        if input.max_distance_km > py_float(&max_distance).unwrap_or_else(|m| crash(m)) {
            return Err(AdapterError::invalid_input(format!(
                "max_distance_km is at most {}",
                py_str(&max_distance)
            )));
        }
        if let Some(trace) = &input.trace {
            check_trace(trace)?;
        }
        let source = match input.source.as_deref() {
            Some(s) if !s.is_empty() => s.to_owned(),
            _ => py_str(&cfg(&config, "source", json!("terrain"))),
        };
        ctx.rate().acquire().await?;

        let dist = skyline::ray_distances(input.max_distance_km * 1000.0);
        let mut fetched: HashMap<(i64, i64, i64), Option<MapTile>> = HashMap::new();
        let mut decoded: HashMap<(i64, i64, i64), Heights> = HashMap::new();
        let mut scenes: Vec<Scene> = Vec::new();
        let total = input.viewpoints.len();
        for (index, vp) in input.viewpoints.iter().enumerate() {
            let (az_left, az_span) = view_span(vp.heading, &input);
            let full = az_span >= 360.0;
            let columns = npy::round_int(az_span / 0.05).clamp(256, MAX_COLUMNS) as usize;
            let azimuths = skyline::azimuth_grid(az_left, az_span, columns);
            let (lat, lon, d) = (vp.latitude, vp.longitude, dist.clone());
            let rays = blocking(move || skyline::rays(lat, lon, &azimuths, &d)).await;
            let int_cfg = |key: &str, default: i64| {
                py_int(&cfg(&config, key, json!(default))).unwrap_or_else(|m| crash(m))
            };
            let (max_zoom, min_zoom, max_tiles) =
                (int_cfg("max_zoom", 14), int_cfg("min_zoom", 7), int_cfg("max_tiles", 64));
            let (rays, plan) = blocking(move || {
                let plan = skyline::plan_zoom(&rays, max_zoom, min_zoom, max_tiles);
                (rays, plan)
            })
            .await;
            let (zoom, need) = plan?;
            for (done, &(x, y)) in need.iter().enumerate() {
                let done = done + 1;
                if ctx.cancelled().is_set() {
                    return Err(cancelled());
                }
                let key = (zoom, x, y);
                if let std::collections::hash_map::Entry::Vacant(slot) = fetched.entry(key) {
                    let tile = ctx.map_tile(Some(&source), zoom, x, y).await?;
                    slot.insert(tile.clone());
                    if let Some(tile) = tile {
                        if !skyline::ENCODINGS.contains(&tile.encoding.as_str()) {
                            return Err(AdapterError::not_configured(format!(
                                "imagery source {} is not an elevation source: set its encoding to terrarium or mapbox",
                                heimdall_adapter_sdk::pystr::repr(&tile.source)
                            )));
                        }
                        let heights =
                            blocking(move || skyline::decode_tile(&tile.data, &tile.encoding)).await?;
                        decoded.insert(key, heights);
                    }
                }
                if done % 8 == 0 || done == need.len() {
                    ctx.progress(
                        85.0 * (index as f64 + done as f64 / need.len() as f64) / total as f64,
                        &format!("viewpoint {}/{total}: tile {done}/{}", index + 1, need.len()),
                    )
                    .await?;
                }
            }
            let tiles: BTreeMap<(i64, i64), Option<Heights>> =
                need.iter().map(|&(x, y)| ((x, y), decoded.get(&(zoom, x, y)).cloned())).collect();
            let n = 1_i64 << zoom;
            let origin_x = npy::irem((rays.origin.0 * n as f64) as i64, n);
            let floor = input.floor_at_sea_level.then_some(0.0_f32);
            let dem = skyline::Dem::new(zoom, &tiles, origin_x, floor)?;
            let resolution_m = dem.resolution_m(vp.latitude);
            let eye_height = input.eye_height_m;
            let horizon = blocking(move || skyline::horizon(&dem, &rays, eye_height)).await;
            let fit = match &input.trace {
                None => None,
                Some(trace) => {
                    let options = FitOptions {
                        step: az_span / columns as f64,
                        full_circle: full,
                        fov: input.fov,
                        aspect: input.aspect,
                        heading: if full { None } else { vp.heading },
                        tolerance: input.heading_tolerance,
                        fov_tolerance: input.fov_tolerance,
                    };
                    let (trace, h) = (trace.clone(), horizon.clone());
                    Some(blocking(move || skyline::fit_trace(&h, &trace, &options)).await?)
                }
            };
            scenes.push(Scene {
                index,
                vp: vp.clone(),
                az_left,
                az_span,
                zoom,
                resolution_m,
                tiles: need.iter().filter_map(|&(x, y)| fetched[&(zoom, x, y)].clone()).collect(),
                missing: need.iter().filter(|&&(x, y)| fetched[&(zoom, x, y)].is_none()).count() as i64,
                horizon,
                fit,
                rank: None,
            });
        }

        if input.trace.is_some() {
            let mut order: Vec<usize> = (0..scenes.len()).collect();
            order.sort_by(|&a, &b| {
                let key = |s: &Scene| s.fit.map_or(0.0, |f| f.rmse);
                key(&scenes[a]).total_cmp(&key(&scenes[b])).then(scenes[a].index.cmp(&scenes[b].index))
            });
            for (rank, i) in order.into_iter().enumerate() {
                scenes[i].rank = Some(rank as i64 + 1);
            }
        }

        for scene in &scenes {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            let skyline = capture(ctx, &input, scene).await?;
            emit_result(ctx, &skyline).await?;
        }
        ctx.progress(100.0, &format!("{total} skyline{}", plural(total))).await?;
        let mut message = format!("{total} skyline{} from {}", plural(total), scenes[0].tiles[0].source);
        if input.trace.is_some()
            && let Some(best) = scenes.iter().min_by_key(|s| s.rank.unwrap_or(0))
        {
            let name = best.vp.label.clone().unwrap_or_else(|| format!("viewpoint {}", best.index + 1));
            let off = best.fit.map_or(0.0, |f| f.rmse);
            message.push_str(&format!("; the trace fits {name} best (off by {off:.2}°)"));
        }
        Ok(RunSummary { message, results: total as i64, evidence: total as i64, tool_version: None })
    }
}

async fn capture(ctx: &dyn RunContext, input: &TerrainInput, scene: &Scene) -> Result<Skyline, AdapterError> {
    let (h, fit, vp) = (&scene.horizon, scene.fit, &scene.vp);
    let overlay = match (fit, &input.trace) {
        (Some(fit), Some(trace)) => {
            let (az, el) = skyline::trace_angles(trace, fit.fov, input.aspect);
            Some((
                az.iter().map(|a| fit.heading + a).collect::<Vec<_>>(),
                el.iter().map(|e| e - fit.vertical_offset).collect::<Vec<_>>(),
            ))
        }
        _ => None,
    };
    let (hh, az_left, az_span) = (h.clone(), scene.az_left, scene.az_span);
    let view = blocking(move || {
        render::render(&hh, az_left, az_span, overlay.as_ref().map(|(a, e)| (a.as_slice(), e.as_slice())))
    })
    .await;
    let match_ = fit.map(|fit| TraceMatch {
        rank: scene.rank.unwrap_or(0),
        rmse_deg: npy::round(fit.rmse, 4),
        score: npy::round(fit.score, 4),
        heading: npy::round(fit.heading, 2),
        vertical_offset_deg: npy::round(fit.vertical_offset, 3),
        fov: npy::round(fit.fov, 2),
    });
    let top = npy::argmax(&h.elevation);
    let first = &scene.tiles[0];
    let source = first.source.clone();
    let mut transform = Map::new();
    let mut put = |k: &str, v: Value| {
        transform.insert(k.to_owned(), v);
    };
    put("op", json!("terrain_skyline"));
    put("tool", json!(TOOL));
    put("tool_version", json!(TOOL_VERSION));
    put("adapter_version", json!(META.version));
    put("source", json!(source));
    put("encoding", json!(first.encoding));
    put("zoom", json!(scene.zoom));
    put("viewpoint", json!([vp.longitude, vp.latitude]));
    put("heading", json!(vp.heading));
    put("fov", json!(input.fov));
    put("eye_height_m", json!(input.eye_height_m));
    put("max_distance_m", json!(input.max_distance_km * 1000.0));
    put("floor_at_sea_level", json!(input.floor_at_sea_level));
    put("refraction_k", json!(skyline::REFRACTION_K));
    put(
        "view",
        json!({
            "width": view.width,
            "height": view.height,
            "az_left": npy::round(view.az_left, 4),
            "az_span": npy::round(view.az_span, 4),
            "el_top": npy::round(view.el_top, 4),
            "el_bottom": npy::round(view.el_bottom, 4),
        }),
    );
    put("trace", json!(input.trace));
    put("match", serde_json::to_value(&match_).unwrap_or(Value::Null));
    put(
        "tiles",
        Value::Array(
            scene
                .tiles
                .iter()
                .map(|t| {
                    json!({"z": t.z, "x": t.x, "y": t.y, "url": t.url,
                           "fetched_at": heimdall_core::timeutil::py_isoformat(t.fetched_at)})
                })
                .collect(),
        ),
    );
    put("missing_tiles", json!(scene.missing));
    let options = CaptureOptions {
        mime: Some("image/png".to_owned()),
        source_url: Some(first.url.clone()),
        original_name: Some(format!(
            "skyline_{source}_z{}_{:.5}_{:.5}.png",
            scene.zoom, vp.latitude, vp.longitude
        )),
        transform: Some(transform),
        ..CaptureOptions::default()
    };
    let reference = ctx.capture(CaptureData::Bytes(view.png), options).await?;
    Ok(Skyline {
        index: scene.index as i64,
        label: vp.label.clone(),
        latitude: vp.latitude,
        longitude: vp.longitude,
        heading: vp.heading,
        az_left: npy::round(view.az_left, 4),
        az_span: npy::round(view.az_span, 4),
        ground_m: npy::round(h.ground, 1),
        eye_m: npy::round(h.eye, 1),
        source,
        zoom: scene.zoom,
        resolution_m: npy::round(scene.resolution_m, 1),
        tiles: scene.tiles.len() as i64,
        missing: scene.missing,
        sha256: reference.sha256.to_string(),
        width: view.width,
        height: view.height + render::AXIS_PX,
        el_top: npy::round(view.el_top, 3),
        el_bottom: npy::round(view.el_bottom, 3),
        max_elevation_deg: npy::round(h.elevation[top], 3),
        max_elevation_azimuth: npy::round(h.azimuths[top], 2),
        profile: thin_profile(h, scene.az_left, PROFILE_POINTS),
        match_,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "geo_terrain");
    }
}
