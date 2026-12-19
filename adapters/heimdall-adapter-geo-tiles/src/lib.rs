//! `geo_tiles` (MG.4, GEO-003 part, card A12): a mosaic of imagery tiles around a point, captured
//! as evidence. Port of `backend/heimdall/adapters/geo_tiles/`.
//!
//! The geolocation agent and the operator use it to compare a candidate location with the picture,
//! and a confirmed geolocation's verification bundle cites it. Tiles come from a configured imagery
//! source through `ctx.map_tile`, that is through the worker's tile service: its disk cache, its
//! egress route and its rate limit, which the map in the UI shares. Nothing is emitted to the
//! graph; the mosaic is a reference image, and its `transform` names every tile, its URL and when
//! it was fetched, the zoom and the mosaic's extent.
//!
//! The mosaic is `span`×`span` tiles centred on the tile holding the point; a tile the source
//! doesn't have, or that can't be read, is left grey. The reference stitches with Pillow;
//! [`mosaic`] opens and converts each tile as Pillow does and [`png`] writes the mosaic as Pillow's
//! PNG writer does. The README lists where the port differs.

pub mod mosaic;
pub mod png;
pub mod resample;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, MapTile};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, cancelled,
    emit_result,
};
use heimdall_core::canonical::py_float_repr;
use heimdall_core::timeutil::py_isoformat;
use heimdall_geoint_types::lax;
use heimdall_imaging::tilemath::{lonlat_to_pixel, lonlat_to_tile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use mosaic::{TILE_PX, TileTooLarge, stitch, tile_pixels};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// What the evidence's `transform` names as the tool: the `image` crate, whose decoders read the
/// tiles (the reference names Pillow and its version).
pub const TOOL: &str = "image";
/// The `image` crate's version, as pinned in the workspace's `Cargo.toml`.
pub const TOOL_VERSION: &str = "0.25.10";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_tiles's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoTiles {
    GeoTiles
}

/// The job input (`TilesInput`): a point, a zoom, how many tiles a side, and the imagery source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TilesInput {
    pub latitude: f64,
    pub longitude: f64,
    pub zoom: i64,
    pub span: i64,
    pub source: Option<String>,
}

/// A float field with `ge`/`le` bounds. pydantic checks `le` first, so NaN fails it.
fn read_float(
    min: f64,
    max: f64,
    min_text: &'static str,
    max_text: &'static str,
) -> impl Fn(&Value) -> Result<f64, String> {
    move |value| {
        let f = lax::float(value)?;
        if f.is_nan() || f > max {
            Err(format!("Input should be less than or equal to {max_text}"))
        } else if f < min {
            Err(format!("Input should be greater than or equal to {min_text}"))
        } else {
            Ok(f)
        }
    }
}

fn read_int(min: i64, max: i64) -> impl Fn(&Value) -> Result<i64, String> {
    move |value| match lax::int(value)? {
        n if n < min => Err(format!("Input should be greater than or equal to {min}")),
        n if n > max => Err(format!("Input should be less than or equal to {max}")),
        n => Ok(n),
    }
}

fn read_source(value: &Value) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        _ => Err("Input should be a valid string".to_owned()),
    }
}

/// Reads one field; absent is `default`, or "Field required" without one.
fn field<T>(
    object: &Map<String, Value>,
    name: &str,
    default: Option<T>,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    match object.get(name) {
        None => {
            if default.is_none() {
                errors.push(InputError::at(name, "Field required"));
            }
            default
        }
        Some(value) => match read(value) {
            Ok(v) => Some(v),
            Err(msg) => {
                errors.push(InputError::at(name, msg));
                None
            }
        },
    }
}

impl AdapterInput for TilesInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of TilesInput",
            )]);
        };
        let mut errors = Vec::new();
        let latitude =
            field(object, "latitude", None, &mut errors, read_float(-85.05, 85.05, "-85.05", "85.05"));
        let longitude =
            field(object, "longitude", None, &mut errors, read_float(-180.0, 180.0, "-180", "180"));
        let zoom = field(object, "zoom", Some(18), &mut errors, read_int(1, 22));
        let span = field(object, "span", Some(3), &mut errors, read_int(1, 9));
        let source = field(object, "source", Some(None), &mut errors, read_source);
        match (latitude, longitude, zoom, span, source) {
            (Some(latitude), Some(longitude), Some(zoom), Some(span), Some(source)) if errors.is_empty() => {
                Ok(TilesInput { latitude, longitude, zoom, span, source })
            }
            _ => Err(errors),
        }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "latitude": {"maximum": 85.05, "minimum": -85.05, "title": "Latitude", "type": "number"},
                "longitude": {"maximum": 180, "minimum": -180, "title": "Longitude", "type": "number"},
                "zoom": {"default": 18, "maximum": 22, "minimum": 1, "title": "Zoom", "type": "integer"},
                "span": {
                    "default": 3,
                    "description": "Odd: 1, 3, 5 \u{2026}",
                    "maximum": 9,
                    "minimum": 1,
                    "title": "Tiles per side",
                    "type": "integer",
                },
                "source": {
                    "anyOf": [{"type": "string"}, {"type": "null"}],
                    "default": null,
                    "description": "Default: the first configured",
                    "title": "Imagery source",
                },
            },
            "required": ["latitude", "longitude"],
            "title": "TilesInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

/// The run's result (`TileMosaic`): the mosaic's evidence item and where it lies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TileMosaic {
    pub sha256: String,
    pub source: String,
    pub zoom: i64,
    pub width: i64,
    pub height: i64,
    /// West, south, east, north of the mosaic.
    pub bbox: Vec<f64>,
    /// The point's x, y in the mosaic's pixels.
    pub point_px: Vec<f64>,
    pub tiles: i64,
    pub missing: i64,
}

/// Python's `int(value)` for a config value (as `heimdall-adapter-media-crop` reads its config).
/// Anything `int()` refuses is the reference's unexpected exception, as `"<Type>: <message>"`.
pub fn py_int(value: &Value) -> Result<i128, String> {
    match value {
        Value::Bool(b) => Ok(i128::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i128::from(i))
            } else if let Some(u) = n.as_u64() {
                Ok(i128::from(u))
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.is_nan() {
                    Err("ValueError: cannot convert float NaN to integer".to_owned())
                } else if f.is_infinite() {
                    Err("OverflowError: cannot convert float infinity to integer".to_owned())
                } else {
                    // `int()` truncates toward zero; beyond i128 the limits make no difference.
                    #[allow(clippy::cast_possible_truncation)]
                    Ok(f.trunc() as i128)
                }
            }
        }
        Value::String(text) => {
            let stripped = text.trim_matches(|c: char| c.is_whitespace());
            let unsigned = stripped.strip_prefix(['+', '-']).unwrap_or(stripped);
            let digits_ok = !unsigned.is_empty()
                && !unsigned.starts_with('_')
                && !unsigned.ends_with('_')
                && !unsigned.contains("__")
                && unsigned.chars().all(|c| c.is_ascii_digit() || c == '_');
            let parsed = digits_ok.then(|| stripped.replace('_', "").parse::<i128>().ok()).flatten();
            parsed.ok_or_else(|| {
                format!(
                    "ValueError: invalid literal for int() with base 10: {}",
                    heimdall_adapter_sdk::pystr::repr(text)
                )
            })
        }
        Value::Null => Err(int_type_error("NoneType")),
        Value::Array(_) => Err(int_type_error("list")),
        Value::Object(_) => Err(int_type_error("dict")),
    }
}

fn int_type_error(kind: &str) -> String {
    format!("TypeError: int() argument must be a string, a bytes-like object or a real number, not '{kind}'")
}

/// Python's `str()` of a config value that `int()` took (a number, a bool or a string).
fn py_str(value: &Value) -> String {
    match value {
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::String(text) => text.clone(),
        Value::Number(n) if n.is_f64() => py_float_repr(n.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

/// Python's `round(x, 1)`: the nearest tenth of the exact binary value, ties to even, which is
/// what Rust's fixed-precision formatting gives.
pub fn py_round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// `tilemath.tile_bounds` for any column (the mosaic's edge columns may lie past the antimeridian,
/// so `x` may be negative or at least 2^z): west, south, east, north in degrees.
#[allow(clippy::cast_precision_loss)] // zoom ≤ 22: every value is exact
pub fn tile_bounds(z: i64, x: i64, y: i64) -> [f64; 4] {
    let n = (1_i64 << z) as f64;
    let lat = |yy: i64| (std::f64::consts::PI * (1.0 - 2.0 * yy as f64 / n)).sinh().atan().to_degrees();
    [x as f64 / n * 360.0 - 180.0, lat(y + 1), (x + 1) as f64 / n * 360.0 - 180.0, lat(y)]
}

/// The reference raises an exception it doesn't catch: the runner records it as `InternalError`
/// with this message, which is what a panic in an adapter task stands for (`heimdall-jobs`).
#[allow(clippy::panic)]
fn crash(message: String) -> ! {
    panic!("{message}")
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoTiles;

#[async_trait]
impl Adapter for GeoTiles {
    type Input = TilesInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    #[allow(
        clippy::too_many_lines,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    async fn run(&self, ctx: &dyn RunContext, input: TilesInput) -> Result<RunSummary, AdapterError> {
        if input.span % 2 == 0 {
            return Err(AdapterError::invalid_input(
                "span must be odd, so the point's tile is in the middle",
            ));
        }
        let default_span = json!(5);
        let max_span = ctx.config().get("max_span").unwrap_or(&default_span);
        if i128::from(input.span) > py_int(max_span).unwrap_or_else(|m| crash(m)) {
            return Err(AdapterError::invalid_input(format!("span is at most {} tiles", py_str(max_span))));
        }
        let (z, span) = (input.zoom, input.span);
        let (half, n) = (span / 2, 1_i64 << z);
        let (cx, cy) = lonlat_to_tile(input.longitude, input.latitude, z as u32);
        let (cx, cy) = (cx as i64, cy as i64);
        let mut grid: Vec<((i64, i64), Option<(i64, i64)>)> = Vec::new();
        for row in 0..span {
            for col in 0..span {
                let y = cy - half + row;
                grid.push(((col, row), (0..n).contains(&y).then(|| ((cx - half + col).rem_euclid(n), y))));
            }
        }
        let mut fetched: Vec<((i64, i64), Option<MapTile>)> = Vec::with_capacity(grid.len());
        for (done, (cell, xy)) in grid.iter().enumerate() {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            ctx.rate().acquire().await?;
            let tile = match xy {
                None => None,
                Some((x, y)) => ctx.map_tile(input.source.as_deref(), z, *x, *y).await?,
            };
            fetched.push((*cell, tile));
            let done = done + 1;
            ctx.progress((90 * done) as f64 / grid.len() as f64, &format!("tile {done}/{}", grid.len()))
                .await?;
        }
        let tiles: Vec<&MapTile> = fetched.iter().filter_map(|(_, t)| t.as_ref()).collect();
        let Some(first) = tiles.first() else {
            return Err(AdapterError::invalid_input(format!(
                "the imagery source has no tiles at zoom {z} around this point"
            )));
        };
        let source = first.source.clone();
        let first_url = first.url.clone();
        let parts: Vec<((usize, usize), Option<Vec<u8>>)> = fetched
            .iter()
            .map(|((col, row), t)| ((*col as usize, *row as usize), t.as_ref().map(|t| t.data.clone())))
            .collect();
        let png = tokio::task::spawn_blocking(move || {
            let borrowed: Vec<mosaic::Placed<'_>> =
                parts.iter().map(|(cell, data)| (*cell, data.as_deref())).collect();
            stitch(&borrowed, span as usize)
        })
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()))
        .map_err(|TileTooLarge| AdapterError::invalid_input("imagery tile too large"))?;

        let nw = tile_bounds(z, cx - half, if cy - half >= 0 { cy - half } else { 0 });
        let se = tile_bounds(z, cx + half, (cy + half).min(n - 1));
        let bbox = vec![nw[0], se[1], se[2], nw[3]];
        let (px, py) = lonlat_to_pixel(input.longitude, input.latitude, z as u32, TILE_PX as u64);
        let tile_px = TILE_PX as i64;
        let point = vec![
            py_round1(px - ((cx - half) * tile_px) as f64),
            py_round1(py - ((cy - half) * tile_px) as f64),
        ];
        let centre = fetched.iter().find(|(cell, _)| *cell == (half, half)).and_then(|(_, t)| t.as_ref());
        let mut listed: Vec<(&(i64, i64), &MapTile)> =
            fetched.iter().filter_map(|(cell, t)| t.as_ref().map(|t| (cell, t))).collect();
        listed.sort_by_key(|(cell, _)| **cell);
        let listed: Vec<Value> = listed
            .into_iter()
            .map(|((col, row), t)| {
                json!({
                    "col": col,
                    "row": row,
                    "z": t.z,
                    "x": t.x,
                    "y": t.y,
                    "url": t.url,
                    "fetched_at": py_isoformat(t.fetched_at),
                })
            })
            .collect();
        let mut transform = Map::new();
        transform.insert("op".to_owned(), json!("tile_mosaic"));
        transform.insert("tool".to_owned(), json!(TOOL));
        transform.insert("tool_version".to_owned(), json!(TOOL_VERSION));
        transform.insert("source".to_owned(), json!(source));
        transform.insert("zoom".to_owned(), json!(z));
        transform.insert("span".to_owned(), json!(span));
        transform.insert("center".to_owned(), json!([input.longitude, input.latitude]));
        transform.insert("bbox".to_owned(), json!(bbox));
        transform.insert("point_px".to_owned(), json!(point));
        transform.insert("tiles".to_owned(), Value::Array(listed));
        let options = CaptureOptions {
            mime: Some("image/png".to_owned()),
            source_url: Some(centre.map_or(first_url, |t| t.url.clone())),
            original_name: Some(format!(
                "tiles_{source}_z{z}_{:.5}_{:.5}.png",
                input.latitude, input.longitude
            )),
            transform: Some(transform),
            ..CaptureOptions::default()
        };
        let reference = ctx.capture(CaptureData::Bytes(png), options).await?;
        let size = span * tile_px;
        let count = tiles.len() as i64;
        let missing = grid.len() as i64 - count;
        let result = TileMosaic {
            sha256: reference.sha256.to_string(),
            source: source.clone(),
            zoom: z,
            width: size,
            height: size,
            bbox,
            point_px: point,
            tiles: count,
            missing,
        };
        emit_result(ctx, &result).await?;
        ctx.progress(100.0, &format!("{count} tiles from {source}")).await?;
        let mut message = format!("{span}x{span} tiles at z{z} from {source}");
        if missing != 0 {
            message.push_str(&format!(", {missing} missing"));
        }
        Ok(RunSummary { message, results: 1, evidence: 1, tool_version: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "geo_tiles");
    }

    #[test]
    fn round1_is_pythons() {
        // round(0.25, 1), round(0.75, 1), round(-0.04, 1), round(2.65, 1) in Python 3.12.
        assert_eq!(py_round1(0.25), 0.2);
        assert_eq!(py_round1(0.75), 0.8);
        assert!(py_round1(-0.04).is_sign_negative());
        assert_eq!(py_round1(2.65), 2.6);
    }

    #[test]
    fn config_values_read_as_python_does() {
        assert_eq!(py_int(&json!(4.9)), Ok(4));
        assert_eq!(py_str(&json!(4.9)), "4.9");
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!("3")), "3");
        assert!(py_int(&json!(null)).unwrap_err().starts_with("TypeError"));
    }
}
