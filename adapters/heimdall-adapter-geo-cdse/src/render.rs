//! A render: the Sentinel Hub request for one scene, and what the picture that comes back holds. Pure.

use std::io::Cursor;

use image::{ImageFormat, ImageReader, Limits};
use serde::Serialize;
use serde_json::{Value, json};

use crate::area::Frame;
use crate::scene::{Collection, Scene, Style, zulu};

/// The `op` of a drawn scene's `transform`. `geo_compare` knows a satellite picture by it.
pub const RENDER_OP: &str = "sentinel_render";

/// Sentinel Hub's longest side of a picture, pixels.
pub const HUB_MAX_PX: u32 = 2500;

/// What to show beside a picture made from the data.
pub fn credit(scene: &Scene) -> String {
    format!("Contains modified Copernicus Sentinel data {}, processed by Sentinel Hub", scene.start.year())
}

/// One scene drawn over the area: the result of a render.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SentinelRender {
    /// The picture.
    pub sha256: String,
    /// The scene's catalogue entry.
    pub scene_sha256: String,
    pub scene_id: String,
    pub collection: Collection,
    pub acquired_at: Option<String>,
    pub cloud_cover: Option<f64>,
    pub style: Style,
    pub width: u32,
    pub height: u32,
    pub resolution_m: f64,
    /// West, south, east, north.
    pub bbox: [f64; 4],
    /// Top left, top right, bottom right, bottom left (lon, lat), as a map's image layer takes them.
    pub corners: Value,
    /// The share of the picture that has data; the rest is transparent.
    pub data_share: f64,
    pub credit: String,
    /// The scene as a map tile source, for an operator with a Sentinel Hub configuration (13 §6.5).
    pub tile_url: String,
}

/// The body of the process request. It holds no secret, so the evidence keeps it whole.
pub fn process_body(scene: &Scene, frame: &Frame, evalscript: &str) -> Value {
    let (from, to) = scene.window();
    let mut data = json!({
        "type": scene.collection.id(),
        "dataFilter": {"timeRange": {"from": zulu(from), "to": zulu(to)}},
    });
    if let Some(radar) = &scene.radar {
        data["dataFilter"]["acquisitionMode"] = json!(radar.mode);
        data["dataFilter"]["polarization"] = json!(radar.polarization);
        data["dataFilter"]["resolution"] = json!(radar.resolution);
        // Radar pictures lean towards the satellite; this puts slopes where a map has them.
        data["processing"] =
            json!({"orthorectify": "true", "backCoeff": "GAMMA0_ELLIPSOID", "demInstance": "COPERNICUS_30"});
    }
    json!({
        "input": {
            "bounds": {
                "bbox": frame.mercator,
                "properties": {"crs": "http://www.opengis.net/def/crs/EPSG/0/3857"},
            },
            "data": [data],
        },
        "output": {
            "width": frame.width,
            "height": frame.height,
            "responses": [{"identifier": "default", "format": {"type": "image/png"}}],
        },
        "evalscript": evalscript,
    })
}

/// Reads the picture and returns the share of its pixels that hold data, 0 to 1. The scripts write
/// the data mask as transparency.
pub fn data_share(png: &[u8], frame: &Frame) -> Result<f64, String> {
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(HUB_MAX_PX);
    limits.max_image_height = Some(HUB_MAX_PX);
    reader.limits(limits);
    let picture = reader.decode().map_err(|_| "the answer is not a PNG picture".to_owned())?;
    if (picture.width(), picture.height()) != (frame.width, frame.height) {
        return Err(format!(
            "the picture is {}×{} pixels, not the {}×{} asked for",
            picture.width(),
            picture.height(),
            frame.width,
            frame.height
        ));
    }
    let rgba = picture.into_rgba8();
    let filled = rgba.pixels().filter(|p| p.0[3] > 0).count();
    #[allow(clippy::cast_precision_loss)] // at most 2500², exact
    Ok(filled as f64 / f64::from(frame.width) / f64::from(frame.height))
}
