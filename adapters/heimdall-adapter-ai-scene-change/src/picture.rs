//! A satellite picture of the case, with what its capture recorded. The date, place and scale come
//! from there (`transform`) and never from the job input, as in `geo_compare`.

use std::io::Cursor;

use heimdall_adapter_sdk::{AdapterError, RunContext};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use serde::Serialize;
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The `op` of the pictures this adapter compares: `geo_cdse`'s `RENDER_OP`. An adapter crate can't
/// use another, so the catalogue's tests check that the two agree.
pub const PICTURE_OP: &str = "sentinel_render";
/// The longest side of a picture this adapter reads, pixels; Sentinel Hub draws at most 2,500.
const MAX_PX: u32 = 2500;

/// One of the two pictures: what an answer cites.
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

/// A picture with its facts.
#[derive(Debug, Clone)]
pub struct Picture {
    pub side: Side,
    pub at: OffsetDateTime,
    /// West, south, east, north.
    pub bbox: [f64; 4],
    pub pixels: RgbaImage,
}

/// Reads a PNG picture.
pub fn open(png: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PX);
    limits.max_image_height = Some(MAX_PX);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

/// What a picture's `transform` says; None when it isn't a dated satellite picture.
fn facts(sha256: &str, transform: &Map<String, Value>) -> Option<(Side, OffsetDateTime, [f64; 4])> {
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
        resolution_m: transform.get("resolution_m")?.as_f64().filter(|m| *m > 0.0)?,
        credit: text("credit")?,
    };
    Some((side, at, bbox.try_into().ok()?))
}

/// A picture of the case by its hash.
pub async fn read(ctx: &dyn RunContext, sha256: &str) -> Result<Picture, AdapterError> {
    let short = &sha256[..8];
    let Some(file) = ctx.read_evidence(sha256).await? else {
        return Err(AdapterError::invalid_input(format!("no evidence {short} in this case")));
    };
    let (side, at, bbox) = file.transform.as_ref().and_then(|t| facts(sha256, t)).ok_or_else(|| {
        AdapterError::invalid_input(format!("{short} is not a dated satellite picture Heimdall drew"))
    })?;
    let path = file.path;
    let pixels =
        tokio::task::spawn_blocking(move || open(&std::fs::read(path).ok()?))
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

/// The two in the order they were taken; refused when they can't be compared.
pub fn pair(a: Picture, b: Picture) -> Result<(Picture, Picture), AdapterError> {
    if a.at == b.at {
        return Err(AdapterError::invalid_input("both pictures were taken at the same time"));
    }
    if !same_area(&a, &b) {
        return Err(AdapterError::invalid_input(
            "the pictures don't show the same area; draw both scenes over one area",
        ));
    }
    if a.side.style != b.side.style {
        return Err(AdapterError::invalid_input(format!(
            "one picture is drawn as {} and the other as {}; draw both the same way",
            a.side.style, b.side.style
        )));
    }
    Ok(if b.at < a.at { (b, a) } else { (a, b) })
}
