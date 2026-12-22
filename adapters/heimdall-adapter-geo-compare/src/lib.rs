//! `geo_compare` (GEO-005, card W1.9): two satellite pictures of one place, saved as a before and
//! after comparison.
//!
//! The input names two pictures of the case that `geo_cdse` or `geo_satellite_history` drew. The
//! facts come from what was recorded when they were captured (their `transform`), never from the
//! input: both must show the same area, and the earlier one is "before". The saved picture puts them
//! side by side under their dates, and its own `transform` names both by hash with their scenes, so
//! the swipe view can open the pair again.
//!
//! Local: nothing is fetched and nothing goes to the graph. There is no Python reference.

pub mod caption;
pub mod sheet;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
};
use heimdall_core::evidence::Sha256Hex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::BorrowedFormatItem;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;

use sheet::Layout;

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_compare's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoCompare {
    GeoCompare
}

/// The `op` of the pictures this adapter compares: `geo_cdse`'s `RENDER_OP`. An adapter crate can't
/// use another, so the catalogue's tests check that the two agree.
pub const PICTURE_OP: &str = "sentinel_render";
/// The `op` of a saved comparison.
pub const COMPARISON_OP: &str = "satellite_comparison";

const STAMP: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day] [hour]:[minute] UTC");

// ---------- the input ----------

/// The job input: two satellite pictures of the case, in either order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompareInput {
    pub before_sha256: String,
    pub after_sha256: String,
}

impl AdapterInput for CompareInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            let msg = "Input should be a valid dictionary or instance of CompareInput";
            return Err(vec![InputError::new(Vec::new(), msg)]);
        };
        let mut errors = Vec::new();
        let mut hash = |name: &str| {
            let read = match object.get(name) {
                None | Some(Value::Null) => Err("Field required"),
                Some(Value::String(text)) => text
                    .parse::<Sha256Hex>()
                    .map(String::from)
                    .map_err(|_| "String should match pattern '^[0-9a-f]{64}$'"),
                Some(_) => Err("Input should be a valid string"),
            };
            read.map_err(|msg| errors.push(InputError::at(name, msg))).unwrap_or_default()
        };
        let input = Self { before_sha256: hash("before_sha256"), after_sha256: hash("after_sha256") };
        if errors.is_empty() && input.before_sha256 == input.after_sha256 {
            errors.push(InputError::at("after_sha256", "Value error, this is the same picture"));
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        let picture = |title: &str| json!({"type": "string", "pattern": "^[0-9a-f]{64}$", "title": title, "description": "SHA-256 of a satellite picture in this case"});
        json!({
            "title": "CompareInput",
            "type": "object",
            "description": "Two pictures of the same area, drawn by geo_satellite_history or geo_cdse.",
            "properties": {"before_sha256": picture("Before"), "after_sha256": picture("After")},
            "required": ["before_sha256", "after_sha256"],
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

// ---------- the result ----------

/// One of the two pictures.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Side {
    pub sha256: String,
    pub scene_id: String,
    pub acquired_at: String,
    pub style: String,
    /// Ground metres per pixel.
    pub resolution_m: f64,
    pub credit: String,
}

/// A saved comparison.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SatelliteComparison {
    /// The saved picture.
    pub sha256: String,
    /// The earlier one.
    pub before: Side,
    pub after: Side,
    /// West, south, east, north, as the earlier picture has it.
    pub bbox: [f64; 4],
    /// Top left, top right, bottom right, bottom left (lon, lat).
    pub corners: Value,
    /// Whole days between the two.
    pub days_apart: i64,
    pub layout: Layout,
}

/// A picture with what its capture recorded.
struct Picture {
    side: Side,
    at: OffsetDateTime,
    bbox: [f64; 4],
    pixels: image::RgbaImage,
}

/// What a picture's `transform` says; None when it isn't a dated satellite picture.
fn read_transform(sha256: &str, transform: &Map<String, Value>) -> Option<(Side, OffsetDateTime, [f64; 4])> {
    let text = |key: &str| transform.get(key)?.as_str().map(str::to_owned);
    if text("op")? != PICTURE_OP {
        return None;
    }
    let bbox: Vec<f64> =
        transform.get("bbox")?.as_array()?.iter().map(Value::as_f64).collect::<Option<_>>()?;
    let acquired_at = text("acquired_at")?;
    let at = OffsetDateTime::parse(&acquired_at, &Rfc3339).ok()?;
    let side = Side {
        sha256: sha256.to_owned(),
        scene_id: text("scene_id")?,
        acquired_at,
        style: text("style")?,
        resolution_m: transform.get("resolution_m")?.as_f64()?,
        credit: text("credit")?,
    };
    Some((side, at, bbox.try_into().ok()?))
}

async fn read_picture(ctx: &dyn RunContext, sha256: &str) -> Result<Picture, AdapterError> {
    let short = &sha256[..8];
    let Some(file) = ctx.read_evidence(sha256).await? else {
        return Err(AdapterError::invalid_input(format!("no evidence {short} in this case")));
    };
    let (side, at, bbox) =
        file.transform.as_ref().and_then(|t| read_transform(sha256, t)).ok_or_else(|| {
            AdapterError::invalid_input(format!("{short} is not a dated satellite picture Heimdall drew"))
        })?;
    let path = file.path;
    let pixels = tokio::task::spawn_blocking(move || sheet::open(&std::fs::read(path).ok()?))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| AdapterError::parse_error(format!("{short} could not be read as a picture")))?;
    Ok(Picture { side, at, bbox, pixels })
}

/// Whether two pictures show the same area, to half a pixel of the coarser one.
fn same_area(a: &Picture, b: &Picture) -> bool {
    let width = f64::from(a.pixels.width().min(b.pixels.width()));
    let height = f64::from(a.pixels.height().min(b.pixels.height()));
    let half = [(a.bbox[2] - a.bbox[0]) / width / 2.0, (a.bbox[3] - a.bbox[1]) / height / 2.0];
    (0..4).all(|i| (a.bbox[i] - b.bbox[i]).abs() <= half[i % 2])
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoCompare;

#[async_trait]
impl Adapter for GeoCompare {
    type Input = CompareInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: CompareInput) -> Result<RunSummary, AdapterError> {
        let mut before = read_picture(ctx, &input.before_sha256).await?;
        let mut after = read_picture(ctx, &input.after_sha256).await?;
        if before.at == after.at {
            return Err(AdapterError::invalid_input("both pictures were taken at the same time"));
        }
        if !same_area(&before, &after) {
            return Err(AdapterError::invalid_input(
                "the pictures don't show the same area; draw both scenes over one area",
            ));
        }
        if after.at < before.at {
            std::mem::swap(&mut before, &mut after);
        }

        let stamp = |p: &Picture| p.at.to_offset(time::UtcOffset::UTC).format(STAMP).unwrap_or_default();
        let captions = [format!("BEFORE {}", stamp(&before)), format!("AFTER {}", stamp(&after))];
        let (left, right) = (before.pixels, after.pixels);
        let (png, layout) =
            tokio::task::spawn_blocking(move || sheet::draw(&left, &right, [&captions[0], &captions[1]]))
                .await
                .map_err(|e| AdapterError::parse_error(format!("the comparison could not be drawn: {e}")))?
                .map_err(|e| AdapterError::parse_error(format!("the comparison could not be drawn: {e}")))?;

        let [west, south, east, north] = before.bbox;
        let corners = json!([[west, north], [east, north], [east, south], [west, south]]);
        let days_apart = (after.at - before.at).whole_days();
        let transform = json!({
            "op": COMPARISON_OP,
            "before": before.side,
            "after": after.side,
            "bbox": before.bbox,
            "corners": corners,
            "layout": layout,
        });
        let days = [before.at.date(), after.at.date()];
        let saved = ctx
            .capture(
                png.into(),
                CaptureOptions {
                    mime: Some("image/png".to_owned()),
                    derived_from: Some(after.side.sha256.clone()),
                    transform: transform.as_object().cloned(),
                    original_name: Some(format!("before_{}_after_{}.png", days[0], days[1])),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        let result = SatelliteComparison {
            sha256: saved.sha256.to_string(),
            before: before.side,
            after: after.side,
            bbox: before.bbox,
            corners,
            days_apart,
            layout,
        };
        emit_result(ctx, &result).await?;
        Ok(RunSummary {
            message: format!("{} and {}, {days_apart} days apart", days[0], days[1]),
            results: 1,
            evidence: 1,
            tool_version: None,
        })
    }
}
