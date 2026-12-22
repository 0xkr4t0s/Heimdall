//! The heat layer: the scores as a see-through picture in Web Mercator, so that a map can lay it over
//! itself by its corners alone.

use heimdall_adapter_sdk::AdapterError;

use crate::index::Bounds;
use crate::plan::Grid;

/// The longest side, pixels.
const MAX_SIDE: f64 = 2048.0;
/// Metres per degree of longitude on the equator.
const DEGREE_M: f64 = 111_319.490_793;
/// From the low end of the scale to the high one: a pale yellow to a dark red, readable over the light
/// and the dark basemap and over imagery.
const RAMP: [[f32; 3]; 5] = [
    [255.0, 237.0, 160.0],
    [254.0, 191.0, 90.0],
    [252.0, 130.0, 58.0],
    [227.0, 50.0, 36.0],
    [150.0, 0.0, 40.0],
];

pub struct Heat {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn mercator(lat: f64) -> f64 {
    lat.to_radians().sin().atanh().to_degrees()
}

fn latitude(y: f64) -> f64 {
    y.to_radians().sinh().atan().to_degrees()
}

/// Colour and opacity for a place `t` (0 to 1) on the scale; nothing at and below its low end.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn colour(t: f32) -> [u8; 4] {
    if t.is_nan() || t <= 0.0 {
        return [0; 4];
    }
    let x = t.min(1.0) * (RAMP.len() - 1) as f32;
    let i = (x as usize).min(RAMP.len() - 2);
    let part = x - i as f32;
    let mix = |k: usize| (RAMP[i][k] + part * (RAMP[i + 1][k] - RAMP[i][k])).round() as u8;
    [mix(0), mix(1), mix(2), ((0.25 + 0.65 * t.min(1.0)) * 255.0).round() as u8]
}

/// Draws the scores over `area`: nothing at `low` and below, darkest at `high`. A pixel that stands for
/// several cells shows the highest, so a small match doesn't vanish from a wide view.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
pub fn heat(grid: &Grid, scores: &[f32], area: &Bounds, low: f64, high: f64) -> Result<Heat, AdapterError> {
    let (top, bottom) = (mercator(area.north), mercator(area.south));
    let middle = f64::midpoint(area.south, area.north).to_radians();
    // Cells per degree of the picture, the same both ways.
    let cells = DEGREE_M * middle.cos() / grid.resolution;
    let (across, down) = ((area.east - area.west) * cells, (top - bottom) * cells);
    let shrink = (MAX_SIDE / across.max(down)).min(1.0);
    let side = |n: f64| (n * shrink).round().clamp(1.0, MAX_SIDE) as u32;
    let (width, height) = (side(across), side(down));
    let half = ((1.0 / shrink).ceil() as i64) / 2;

    let at = |col: i64, row: i64| {
        let (col, row) = (usize::try_from(col).ok()?, usize::try_from(row).ok()?);
        (col < grid.cols && row < grid.rows).then(|| scores[row * grid.cols + col])
    };
    let scale = (high - low).max(1e-9);
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        let lat = latitude(top - (f64::from(y) + 0.5) / f64::from(height) * (top - bottom));
        for x in 0..width {
            let lon = area.west + (f64::from(x) + 0.5) / f64::from(width) * (area.east - area.west);
            let (c, r) = grid.position(lon, lat);
            let (c, r) = (c.round() as i64, r.round() as i64);
            let mut best = f32::NAN;
            for dr in -half..=half {
                for dc in -half..=half {
                    best = best.max(at(c + dc, r + dr).unwrap_or(f32::NAN));
                }
            }
            pixels.extend(colour(((f64::from(best) - low) / scale) as f32));
        }
    }

    let failed = |e: png::EncodingError| AdapterError::parse_error(format!("heat layer: {e}"));
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(&pixels).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(Heat { png, width, height })
}
