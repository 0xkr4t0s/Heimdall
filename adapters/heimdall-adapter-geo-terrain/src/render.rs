//! The rendered view (13 §6.3): one column per ray, equal angles per pixel both ways, terrain shaded
//! by distance (far is lighter) with ridge lines where the distance jumps, a traced skyline in red
//! and an azimuth scale below. Port of `skyline.render`.
//!
//! The reference draws with Pillow, so the drawing here is Pillow's: `ImageDraw.line` (Bresenham for
//! one pixel, a filled quadrilateral through Pillow's polygon scan for a wider line, coordinates
//! truncated to integers), and `ImageDraw.text` in Pillow's default font, whose masks for the scale's
//! labels are in `data/axis_labels.json` (written from Pillow by `geo_terrain_fixtures.py`) and are
//! blended as Pillow blends a mask. The pixels are Pillow's; the PNG's compressed bytes are the `png`
//! crate's.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::npy;
use crate::skyline::Horizon;

pub const SKY: [u8; 3] = [226, 232, 240];
/// Terrain grey by distance, near to far.
pub const NEAR: f64 = 52.0;
pub const FAR: f64 = 196.0;
pub const EDGE: [u8; 3] = [20, 24, 32];
pub const TRACE: [u8; 3] = [220, 38, 38];
/// The azimuth scale's height, below the view.
pub const AXIS_PX: i64 = 16;

/// A rendered view.
#[derive(Debug, Clone)]
pub struct View {
    pub png: Vec<u8>,
    /// The PNG's pixels, RGB, row-major (`width` × `height + AXIS_PX`).
    pub rgb: Vec<u8>,
    pub width: i64,
    /// Of the view itself; the PNG adds an azimuth scale of `AXIS_PX` below.
    pub height: i64,
    pub az_left: f64,
    pub az_span: f64,
    pub el_top: f64,
    pub el_bottom: f64,
}

/// The view as an image. `overlay` is a traced skyline as (azimuths, elevations), drawn in red.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)]
pub fn render(h: &Horizon, az_left: f64, az_span: f64, overlay: Option<(&[f64], &[f64])>) -> View {
    let width = h.azimuths.len();
    let per_px = az_span / width as f64;
    let (mut lo, mut hi) = min_max(&h.elevation);
    if let Some((_, el)) = overlay
        && !el.is_empty()
    {
        let (olo, ohi) = min_max(el);
        if olo < lo {
            lo = olo;
        }
        if ohi > hi {
            hi = ohi;
        }
    }
    let spread = 0.2 * (hi - lo);
    let margin = if spread > 1.0 { spread } else { 1.0 };
    let (top, bottom) = (hi + margin, lo - 2.0 * margin);
    let height = npy::round_int((top - bottom) / per_px).clamp(160, 1024) as usize;
    let v_per_px = (top - bottom) / height as f64;
    let row_angles: Vec<f64> = (0..height).map(|i| top - (i as f64 + 0.5) * v_per_px).collect();

    // For each pixel, the first sample along its ray whose running maximum reaches the pixel's angle.
    let samples = h.dist.len();
    let mut hit = vec![0_usize; height * width];
    for col in 0..width {
        let cover = &h.cover[col * samples..(col + 1) * samples];
        for (row, angle) in row_angles.iter().enumerate() {
            hit[row * width + col] = cover.partition_point(|&c| f64::from(c) < *angle);
        }
    }
    let log_span = (h.dist[samples - 1] / h.dist[0]).ln();
    let d: Vec<f64> = hit.iter().map(|&k| h.dist[k.min(samples - 1)]).collect();
    let canvas_h = height + AXIS_PX as usize;
    let mut canvas = Canvas { width, height: canvas_h, rgb: vec![255; width * canvas_h * 3] };
    for row in 0..height {
        for col in 0..width {
            let i = row * width + col;
            let sky = hit[i] >= samples;
            let color = if sky {
                SKY
            } else if row > 0 && (hit[i - width] >= samples || d[i - width] > d[i] * 1.2) {
                EDGE // a ridge line: terrain with sky, or much farther terrain, right above it
            } else {
                let shade = NEAR + (FAR - NEAR) * (d[i] / h.dist[0]).ln() / log_span;
                let v = shade as u8;
                [v, v, v]
            };
            canvas.set(col as i64, row as i64, color);
        }
    }

    if let Some((az, el)) = overlay
        && az.len() > 1
    {
        let pts: Vec<(i64, i64)> = az
            .iter()
            .zip(el)
            .map(|(a, e)| {
                let x = npy::rem(a - az_left, 360.0) / per_px;
                let y = (top - e) / v_per_px;
                (x as i32 as i64, y as i32 as i64)
            })
            .collect();
        for pair in pts.windows(2) {
            canvas.wide_line(pair[0], pair[1], TRACE, 2);
        }
    }
    let tick: i64 = if az_span <= 60.0 {
        5
    } else if az_span <= 180.0 {
        10
    } else {
        30
    };
    let first = (az_left / tick as f64).ceil() as i64 * tick;
    let ticks = npy::floordiv(az_span, tick as f64) as i64 + 1;
    let height_i = height as i64;
    for k in 0..ticks {
        let az = first + k * tick;
        let x = (az as f64 - az_left) / per_px;
        if x >= width as f64 {
            break;
        }
        let xi = x as i32 as i64;
        canvas.line((xi, height_i), (xi, height_i + 4), EDGE);
        canvas.label(x + 2.0, height_i + 3, &format!("{}°", az.rem_euclid(360)), EDGE);
    }
    View {
        png: canvas.png(),
        rgb: canvas.rgb,
        width: width as i64,
        height: height as i64,
        az_left: npy::rem(az_left, 360.0),
        az_span,
        el_top: top,
        el_bottom: bottom,
    }
}

fn min_max(values: &[f64]) -> (f64, f64) {
    let mut lo = values[0];
    let mut hi = values[0];
    for &v in &values[1..] {
        if v < lo {
            lo = v;
        }
        if v > hi {
            hi = v;
        }
    }
    (lo, hi)
}

// ---------- Pillow's drawing, on an RGB image ----------

struct Canvas {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

/// One edge of Pillow's polygon scan (`Edge` in `Draw.c`).
#[derive(Debug, Clone, Copy)]
struct Edge {
    x0: i64,
    y0: i64,
    xmin: i64,
    xmax: i64,
    ymin: i64,
    ymax: i64,
    dx: f32,
}

impl Edge {
    #[allow(clippy::cast_precision_loss)]
    fn new(x0: i64, y0: i64, x1: i64, y1: i64) -> Self {
        let dx = if y0 == y1 { 0.0 } else { (x1 - x0) as f32 / (y1 - y0) as f32 };
        Edge { x0, y0, xmin: x0.min(x1), xmax: x0.max(x1), ymin: y0.min(y1), ymax: y0.max(y1), dx }
    }

    /// `(y - y0) * dx + x0`, in C's float arithmetic.
    #[allow(clippy::cast_precision_loss)]
    fn x_at(&self, y: i64) -> f32 {
        (y - self.y0) as f32 * self.dx + self.x0 as f32
    }
}

/// `ROUND_UP` of `Draw.c` for a float.
#[allow(clippy::cast_possible_truncation)]
fn round_up_f32(f: f32) -> i64 {
    if f >= 0.0 { f64::from(f + 0.5).floor() as i64 } else { -(f64::from(f.abs()) + 0.5).floor() as i64 }
}

/// `ROUND_DOWN` of `Draw.c` for a float.
#[allow(clippy::cast_possible_truncation)]
fn round_down_f32(f: f32) -> i64 {
    if f >= 0.0 { f64::from(f - 0.5).ceil() as i64 } else { -(f64::from(f.abs()) - 0.5).ceil() as i64 }
}

/// `ROUND_UP` and `ROUND_DOWN` for a double.
#[allow(clippy::cast_possible_truncation)]
fn round_up_f64(f: f64) -> i64 {
    if f >= 0.0 { (f + 0.5).floor() as i64 } else { -(f.abs() + 0.5).floor() as i64 }
}

#[allow(clippy::cast_possible_truncation)]
fn round_down_f64(f: f64) -> i64 {
    if f >= 0.0 { (f - 0.5).ceil() as i64 } else { -(f.abs() - 0.5).ceil() as i64 }
}

impl Canvas {
    #[allow(clippy::cast_possible_wrap)]
    fn inside(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && x < self.width as i64 && y < self.height as i64
    }

    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    fn set(&mut self, x: i64, y: i64, color: [u8; 3]) {
        let i = (y as usize * self.width + x as usize) * 3;
        self.rgb[i..i + 3].copy_from_slice(&color);
    }

    /// `point32`.
    fn point(&mut self, x: i64, y: i64, color: [u8; 3]) {
        if self.inside(x, y) {
            self.set(x, y, color);
        }
    }

    /// `hline32`.
    #[allow(clippy::cast_possible_wrap)]
    fn hline(&mut self, mut x0: i64, y: i64, mut x1: i64, color: [u8; 3]) {
        let w = self.width as i64;
        if y < 0 || y >= self.height as i64 {
            return;
        }
        if x0 < 0 {
            x0 = 0;
        } else if x0 >= w {
            return;
        }
        if x1 < 0 {
            return;
        } else if x1 >= w {
            x1 = w - 1;
        }
        while x0 <= x1 {
            self.set(x0, y, color);
            x0 += 1;
        }
    }

    /// `ImageDraw.line` of one segment, one pixel wide: `line32` and then the end point.
    fn line(&mut self, (mut x0, mut y0): (i64, i64), (x1, y1): (i64, i64), color: [u8; 3]) {
        let (mut dx, xs) = if x1 - x0 < 0 { (x0 - x1, -1) } else { (x1 - x0, 1) };
        let (mut dy, ys) = if y1 - y0 < 0 { (y0 - y1, -1) } else { (y1 - y0, 1) };
        if dx == 0 {
            for _ in 0..dy {
                self.point(x0, y0, color);
                y0 += ys;
            }
        } else if dy == 0 {
            for _ in 0..dx {
                self.point(x0, y0, color);
                x0 += xs;
            }
        } else if dx > dy {
            let n = dx;
            dy += dy;
            let mut e = dy - dx;
            dx += dx;
            for _ in 0..n {
                self.point(x0, y0, color);
                if e >= 0 {
                    y0 += ys;
                    e -= dx;
                }
                e += dy;
                x0 += xs;
            }
        } else {
            let n = dy;
            dx += dx;
            let mut e = dx - dy;
            dy += dy;
            for _ in 0..n {
                self.point(x0, y0, color);
                if e >= 0 {
                    x0 += xs;
                    e -= dy;
                }
                e += dx;
                y0 += ys;
            }
        }
        self.point(x1, y1, color);
    }

    /// `ImagingDrawWideLine`: the segment as a filled quadrilateral.
    #[allow(clippy::cast_precision_loss)]
    fn wide_line(&mut self, (x0, y0): (i64, i64), (x1, y1): (i64, i64), color: [u8; 3], width: i64) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        if dx == 0 && dy == 0 {
            self.point(x0, y0, color);
            return;
        }
        let big = (dx as f64).hypot(dy as f64);
        let small = (width - 1) as f64 / 2.0;
        let ratio_max = round_up_f64(small) as f64 / big;
        let ratio_min = round_down_f64(small) as f64 / big;
        let dxmin = round_down_f64(ratio_min * dy as f64);
        let dxmax = round_down_f64(ratio_max * dy as f64);
        let dymin = round_down_f64(ratio_min * dx as f64);
        let dymax = round_down_f64(ratio_max * dx as f64);
        let v = [
            (x0 - dxmin, y0 + dymax),
            (x1 - dxmin, y1 + dymax),
            (x1 + dxmax, y1 - dymin),
            (x0 + dxmax, y0 - dymin),
        ];
        let edges: Vec<Edge> =
            (0..4).map(|i| Edge::new(v[i].0, v[i].1, v[(i + 1) % 4].0, v[(i + 1) % 4].1)).collect();
        self.polygon(&edges, color);
    }

    /// `polygon_generic` of `Draw.c` (no alpha blending), in its float arithmetic.
    #[allow(clippy::cast_possible_wrap)]
    fn polygon(&mut self, edges: &[Edge], color: [u8; 3]) {
        let mut ymin = self.height as i64 - 1;
        let mut ymax = 0;
        let mut table: Vec<Edge> = Vec::new();
        for e in edges {
            ymin = ymin.min(e.ymin);
            ymax = ymax.max(e.ymax);
            if e.ymin == e.ymax {
                self.hline(e.xmin, e.ymin, e.xmax, color);
                continue;
            }
            table.push(*e);
        }
        ymin = ymin.max(0);
        ymax = ymax.min(self.height as i64);
        let mut xx: Vec<f32> = Vec::with_capacity(table.len() * 2);
        for y in ymin..=ymax {
            xx.clear();
            for (i, cur) in table.iter().enumerate() {
                if y < cur.ymin || y > cur.ymax {
                    continue;
                }
                xx.push(cur.x_at(y));
                if y == cur.ymax && y < ymax {
                    let last = xx[xx.len() - 1];
                    xx.push(last);
                } else if (y == cur.ymin || y == cur.ymax) && cur.dx != 0.0 {
                    // Connect discontiguous corners.
                    for other in &table[..i] {
                        if (y != other.ymin && y != other.ymax) || other.dx == 0.0 {
                            continue;
                        }
                        let last = xx[xx.len() - 1];
                        if last.round() == other.x_at(y).round() {
                            let offset = if y == cur.ymax { -1 } else { 1 };
                            let adjacent = cur.x_at(y + offset);
                            if y + offset >= other.ymin && y + offset <= other.ymax {
                                let adjacent_other = other.x_at(y + offset);
                                let n = xx.len();
                                if last > adjacent + 1.0 && last > adjacent_other + 1.0 {
                                    xx[n - 1] = adjacent.max(adjacent_other).round() + 1.0;
                                } else if last < adjacent - 1.0 && last < adjacent_other - 1.0 {
                                    xx[n - 1] = adjacent.min(adjacent_other).round() - 1.0;
                                }
                                break;
                            }
                        }
                    }
                }
            }
            xx.sort_by(f32::total_cmp);
            let mut i = 1;
            while i < xx.len() {
                self.hline(round_up_f32(xx[i - 1]), y, round_down_f32(xx[i]), color);
                i += 2;
            }
        }
    }

    /// `ImageDraw.text((x, y), label, fill=color)` in Pillow's default font, for a label of the
    /// azimuth scale: the mask for the start's sub-pixel position, blended as `fill_mask_L` blends.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn label(&mut self, x: f64, y: i64, text: &str, color: [u8; 3]) {
        let Some(label) = LABELS.get(text) else { return };
        let (xi, frac) = (x.trunc(), x - x.trunc());
        // FreeType gets the pen at round(start · 64) in 26.6 units (`font_render`, C float maths).
        let r = f64::from(frac as f32 * 64.0).round() as usize;
        let mask = &label.variants[label.by_start[r.min(64)]];
        let (left, top) = (xi as i64 + mask.offset[0], y + mask.offset[1]);
        for my in 0..mask.height {
            for mx in 0..mask.width {
                let (px, py) = (left + mx as i64, top + my as i64);
                let a = u32::from(mask.mask[my * mask.width + mx]);
                if !self.inside(px, py) {
                    continue;
                }
                let i = (py as usize * self.width + px as usize) * 3;
                for (band, ink) in color.iter().enumerate() {
                    let tmp = u32::from(self.rgb[i + band]) * (255 - a) + u32::from(*ink) * a + 128;
                    self.rgb[i + band] = (((tmp >> 8) + tmp) >> 8) as u8;
                }
            }
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::High);
            #[allow(clippy::expect_used)] // writing to a Vec
            let mut writer = enc.write_header().expect("PNG header");
            #[allow(clippy::expect_used)]
            writer.write_image_data(&self.rgb).expect("PNG data");
        }
        out
    }
}

// ---------- the scale's labels ----------

#[derive(Debug, Deserialize)]
struct LabelFile {
    labels: HashMap<String, RawLabel>,
}

#[derive(Debug, Deserialize)]
struct RawLabel {
    variants: Vec<RawMask>,
    by_start: Vec<usize>,
}

#[derive(Debug, Deserialize)]
struct RawMask {
    width: usize,
    height: usize,
    offset: [i64; 2],
    mask: String,
}

struct Mask {
    width: usize,
    height: usize,
    offset: [i64; 2],
    mask: Vec<u8>,
}

struct Label {
    variants: Vec<Mask>,
    by_start: Vec<usize>,
}

/// Pillow's masks for "0°" to "355°", by sub-pixel start (`data/axis_labels.json`).
static LABELS: LazyLock<HashMap<String, Label>> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the tests read it
    let file: LabelFile =
        serde_json::from_str(include_str!("../data/axis_labels.json")).expect("axis_labels.json reads");
    file.labels
        .into_iter()
        .map(|(text, raw)| {
            let variants = raw
                .variants
                .into_iter()
                .map(|m| Mask {
                    width: m.width,
                    height: m.height,
                    offset: m.offset,
                    #[allow(clippy::expect_used)]
                    mask: hex::decode(&m.mask).expect("axis_labels.json masks are hex"),
                })
                .collect();
            (text, Label { variants, by_start: raw.by_start })
        })
        .collect()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_label_of_the_scale_has_masks() {
        for az in (0..360).step_by(5) {
            let label = &LABELS[&format!("{az}°")];
            assert_eq!(label.by_start.len(), 65);
            for m in &label.variants {
                assert_eq!(m.mask.len(), m.width * m.height);
            }
        }
    }
}
