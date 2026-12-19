//! Skyline geometry (13 §6.3): pure functions, no I/O. Port of `geo_terrain/skyline.py`.
//!
//! From a viewpoint, rays go out along each azimuth. Along a ray the terrain's elevation angle (above
//! the observer's horizontal, with the earth's curvature and standard refraction) is sampled from the
//! elevation model; the largest angle on the ray is the skyline in that direction. The running
//! maximum along the ray also tells which stretch of terrain each pixel of a rendered view shows.
//!
//! Angles are degrees, azimuths clockwise from north, distances and heights metres. Arrays that are
//! two-dimensional in the reference (azimuth × distance) are row-major `Vec`s here, and every
//! operation is done in the reference's order, so the numbers are numpy's to the last bit.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use heimdall_adapter_sdk::AdapterError;

use crate::npy;

pub const EARTH_RADIUS_M: f64 = 6_371_008.8;
/// Standard atmospheric refraction: light bends as if the earth's radius were R / (1 - k).
pub const REFRACTION_K: f64 = 0.13;
pub const EFFECTIVE_RADIUS_M: f64 = EARTH_RADIUS_M / (1.0 - REFRACTION_K);
/// Web Mercator's latitude limit (`heimdall.core.tilemath.MAX_LAT`).
pub const MAX_LAT: f64 = 85.051_128_779_806_6;

pub const ENCODINGS: [&str; 2] = ["terrarium", "mapbox"];
/// Tiles are planned as 256 px ones; 512 px tiles need no more of them.
pub const PLAN_TILE_PX: i64 = 256;
/// Points are binned to cells of 1/32 of a tile at the deepest zoom before planning.
pub const PLAN_CELLS: i64 = 5;

/// Pillow's decompression-bomb limit: twice `Image.MAX_IMAGE_PIXELS`.
const BOMB_PIXELS: u64 = 2 * 89_478_485;

// ---------- elevation tiles ----------

/// One decoded elevation tile: `px` × `px` heights in metres, row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct Heights {
    pub px: usize,
    pub data: Vec<f32>,
}

/// Heights in metres from one elevation tile (a lossless RGB image, 256 or 512 px square).
///
/// `terrarium`: (R·256 + G + B/256) - 32768. `mapbox` (Terrain-RGB): -10000 + (R·65536 + G·256 + B)·0.1.
/// The image is read as Pillow reads it (`Image.open(...).convert("RGB")`); see the README.
pub fn decode_tile(data: &[u8], encoding: &str) -> Result<Heights, AdapterError> {
    if !ENCODINGS.contains(&encoding) {
        return Err(AdapterError::parse_error(format!(
            "unknown elevation encoding {}",
            heimdall_adapter_sdk::pystr::repr(encoding)
        )));
    }
    let unreadable = |kind: &str| AdapterError::parse_error(format!("elevation tile unreadable: {kind}"));
    let format = pillow_format(data).ok_or_else(|| unreadable("UnidentifiedImageError"))?;
    let (width, height) = match format {
        "PNG" => png_size(data),
        _ => image::ImageReader::new(std::io::Cursor::new(data))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok()),
    }
    .ok_or_else(|| unreadable("UnidentifiedImageError"))?;
    if u64::from(width) * u64::from(height) > BOMB_PIXELS {
        return Err(unreadable("DecompressionBombError"));
    }
    if format != "PNG" && format != "WEBP" {
        return Err(AdapterError::parse_error(format!(
            "elevation tile is {format}, which is lossy; need PNG or WebP"
        )));
    }
    if width != height || (width != 256 && width != 512) {
        return Err(AdapterError::parse_error(format!(
            "elevation tile is {width}x{height}; need 256 or 512 px square"
        )));
    }
    let rgb =
        if format == "PNG" { png_rgb(data) } else { webp_rgb(data) }.ok_or_else(|| unreadable("OSError"))?;
    let terrarium = encoding == "terrarium";
    let data = rgb
        .chunks_exact(3)
        .map(|p| {
            let (r, g, b) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
            let h = if terrarium {
                r * 256.0 + g + b / 256.0 - 32768.0
            } else {
                -10000.0 + (r * 65536.0 + g * 256.0 + b) * 0.1
            };
            #[allow(clippy::cast_possible_truncation)]
            let h = h as f32;
            h
        })
        .collect();
    Ok(Heights { px: width as usize, data })
}

/// The format Pillow's `Image.open` names, by the file's signature; None where it can't identify it.
fn pillow_format(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("PNG");
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("WEBP");
    }
    match image::guess_format(data).ok()? {
        image::ImageFormat::Jpeg => Some("JPEG"),
        image::ImageFormat::Gif => Some("GIF"),
        image::ImageFormat::Bmp => Some("BMP"),
        image::ImageFormat::Tiff => Some("TIFF"),
        image::ImageFormat::Ico => Some("ICO"),
        image::ImageFormat::Qoi => Some("QOI"),
        image::ImageFormat::Pnm => Some("PPM"),
        _ => None,
    }
}

fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    // IHDR is the first chunk: length, "IHDR", width, height.
    if data.len() < 24 || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?);
    Some((width, height))
}

/// A PNG's pixels as Pillow's `convert("RGB")` gives them: palette looked up (an index past the
/// palette is black), low bit depths scaled (1 bit: 0/255), 16-bit samples by their high byte except
/// 16-bit grey, which is clipped at 255 (Pillow's `I;16`), alpha dropped.
fn png_rgb(data: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let info = reader.info();
    let (w, h) = (frame.width as usize, frame.height as usize);
    let depth = frame.bit_depth as u8 as usize;
    let line = frame.line_size;
    let palette = info.palette.as_deref().unwrap_or(&[]).to_vec();
    let mut out = Vec::with_capacity(w * h * 3);
    for row in buf[..line * h].chunks_exact(line) {
        for x in 0..w {
            let sample = |i: usize| -> u16 {
                match depth {
                    16 => u16::from_be_bytes([row[2 * i], row[2 * i + 1]]),
                    8 => u16::from(row[i]),
                    _ => {
                        let per = 8 / depth;
                        let byte = row[i / per];
                        let shift = 8 - depth * (i % per + 1);
                        u16::from((byte >> shift) & ((1 << depth) - 1) as u8)
                    }
                }
            };
            let high = |v: u16| -> u8 { if depth == 16 { (v >> 8) as u8 } else { v as u8 } };
            match frame.color_type {
                png::ColorType::Grayscale => {
                    let v = sample(x);
                    let g = match depth {
                        1 => {
                            if v == 0 {
                                0
                            } else {
                                255
                            }
                        }
                        2 => (v * 85) as u8,
                        4 => (v * 17) as u8,
                        8 => v as u8,
                        _ => v.min(255) as u8,
                    };
                    out.extend([g, g, g]);
                }
                png::ColorType::GrayscaleAlpha => {
                    let g = high(sample(2 * x));
                    out.extend([g, g, g]);
                }
                png::ColorType::Rgb => {
                    out.extend([high(sample(3 * x)), high(sample(3 * x + 1)), high(sample(3 * x + 2))])
                }
                png::ColorType::Rgba => {
                    out.extend([high(sample(4 * x)), high(sample(4 * x + 1)), high(sample(4 * x + 2))])
                }
                png::ColorType::Indexed => {
                    let i = usize::from(sample(x)) * 3;
                    out.extend(palette.get(i..i + 3).map_or([0, 0, 0], |c| [c[0], c[1], c[2]]));
                }
            }
        }
    }
    Some(out)
}

fn webp_rgb(data: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory_with_format(data, image::ImageFormat::WebP).ok()?;
    Some(img.to_rgb8().into_raw())
}

/// A terrarium PNG of `heights` (metres, `px` × `px`). Used by tests: the pixels are the reference's
/// `encode_terrarium`'s.
pub fn encode_terrarium(heights: &[f64], px: u32) -> Vec<u8> {
    let rgb: Vec<u8> = heights
        .iter()
        .flat_map(|&h| {
            let v = (h + 32768.0).clamp(0.0, 65535.996);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let px = [
                (v / 256.0).floor() as u8,
                npy::rem(v, 256.0).floor() as u8,
                ((v - v.floor()) * 256.0).floor() as u8,
            ];
            px
        })
        .collect();
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, px, px);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        #[allow(clippy::expect_used)] // writing to a Vec
        let mut writer = enc.write_header().expect("PNG header");
        #[allow(clippy::expect_used)]
        writer.write_image_data(&rgb).expect("PNG data");
    }
    out
}

// ---------- positions and tiles ----------

/// Web Mercator position as fractions of the world square: x from the antimeridian east, y from
/// the northern edge south. Longitudes wrap; latitudes clamp to the Mercator limit.
pub fn world_fraction(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.clamp(-MAX_LAT, MAX_LAT);
    let fx = npy::rem((lon + 180.0) / 360.0, 1.0);
    let fy = (1.0 - npy::asinh(lat.to_radians().tan()) / std::f64::consts::PI) / 2.0;
    (fx, fy)
}

/// The distinct cells (x · n + y at zoom `zoom`) that hold the points, sorted.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn plan_cells(fx: &[f64], fy: &[f64], zoom: i64) -> Vec<i64> {
    let n = 1_i64 << zoom;
    let nf = n as f64;
    let mut cells: Vec<i64> = fx
        .iter()
        .zip(fy)
        .map(|(&x, &y)| {
            let cx = (npy::rem(x, 1.0) * nf).floor() as i64;
            let cy = (y * nf).floor().clamp(0.0, (n - 1) as f64) as i64;
            cx * n + cy
        })
        .collect();
    cells.sort_unstable();
    cells.dedup();
    cells
}

/// The tiles at zoom `z` that hold the cells, and their neighbours where a cell is close enough to
/// an edge for interpolation between pixel centres to reach across it.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn tiles_needed(cells: &[i64], cell_zoom: i64, z: i64) -> BTreeSet<(i64, i64)> {
    let (n, shift) = (1_i64 << cell_zoom, cell_zoom - z);
    let pad = 1.max((0.75 * (1_i64 << shift) as f64 / PLAN_TILE_PX as f64).ceil() as i64);
    let mut out = BTreeSet::new();
    for &cell in cells {
        let (x, y) = (cell.div_euclid(n), cell.rem_euclid(n));
        for dx in [-pad, pad] {
            for dy in [-pad, pad] {
                let tx = (x + dx).rem_euclid(n) >> shift;
                let ty = (y + dy).clamp(0, n - 1) >> shift;
                out.insert((tx, ty));
            }
        }
    }
    out
}

/// Elevation tiles of one zoom laid out as one array around a reference tile column, so the
/// antimeridian is no seam. A tile the source doesn't have counts as sea level.
#[derive(Debug, Clone)]
pub struct Dem {
    pub z: i64,
    pub n: i64,
    pub tile_px: i64,
    ref_x: i64,
    x0: i64,
    y0: i64,
    rows: usize,
    cols: usize,
    grid: Vec<f32>,
}

impl Dem {
    pub fn new(
        z: i64,
        tiles: &BTreeMap<(i64, i64), Option<Heights>>,
        ref_x: i64,
        floor_m: Option<f32>,
    ) -> Result<Self, AdapterError> {
        let present: Vec<(&(i64, i64), &Heights)> =
            tiles.iter().filter_map(|(k, v)| v.as_ref().map(|v| (k, v))).collect();
        let Some((_, first)) = present.first() else {
            return Err(AdapterError::invalid_input("the elevation source has no tiles here"));
        };
        if present.iter().any(|(_, t)| t.px != first.px) {
            return Err(AdapterError::parse_error("elevation tiles differ in size"));
        }
        let n = 1_i64 << z;
        let px = first.px;
        let tile_px = px as i64;
        let rel = |x: i64| npy::irem(x - ref_x + n / 2, n) - n / 2;
        let x0 = tiles.keys().map(|k| rel(k.0)).min().unwrap_or(0);
        let x1 = tiles.keys().map(|k| rel(k.0)).max().unwrap_or(0);
        let y0 = tiles.keys().map(|k| k.1).min().unwrap_or(0);
        let y1 = tiles.keys().map(|k| k.1).max().unwrap_or(0);
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let (cols, rows) = (((x1 - x0 + 1) as usize) * px, ((y1 - y0 + 1) as usize) * px);
        let mut grid = vec![0.0_f32; rows * cols];
        for ((x, y), tile) in present {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let (r, c) = (((y - y0) as usize) * px, ((rel(*x) - x0) as usize) * px);
            for i in 0..px {
                grid[(r + i) * cols + c..(r + i) * cols + c + px]
                    .copy_from_slice(&tile.data[i * px..(i + 1) * px]);
            }
        }
        if let Some(floor) = floor_m {
            for v in &mut grid {
                if *v < floor {
                    *v = floor;
                }
            }
        }
        Ok(Self { z, n, tile_px, ref_x, x0, y0, rows, cols, grid })
    }

    /// The height at a world fraction, bilinear between pixel centres.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn sample(&self, fx: f64, fy: f64) -> f32 {
        let size = self.n * self.tile_px;
        let half = size as f64 / 2.0;
        let col = npy::rem(fx * size as f64 - (self.ref_x * self.tile_px) as f64 + half, size as f64)
            - half
            - (self.x0 * self.tile_px) as f64
            - 0.5;
        let row = fy * size as f64 - (self.y0 * self.tile_px) as f64 - 0.5;
        let (h, w) = (self.rows, self.cols);
        let col = col.clamp(0.0, (w - 1) as f64);
        let row = row.clamp(0.0, (h - 1) as f64);
        let c0 = if w > 1 { (col.floor() as usize).min(w - 2) } else { 0 };
        let r0 = if h > 1 { (row.floor() as usize).min(h - 2) } else { 0 };
        let (tc, tr) = (col - c0 as f64, row - r0 as f64);
        let g = |r: usize, c: usize| f64::from(self.grid[r * w + c]);
        let top = g(r0, c0) * (1.0 - tc) + g(r0, c0 + 1) * tc;
        let bottom = g(r0 + 1, c0) * (1.0 - tc) + g(r0 + 1, c0 + 1) * tc;
        (top * (1.0 - tr) + bottom * tr) as f32
    }

    /// Ground size of one elevation pixel at this latitude.
    #[allow(clippy::cast_precision_loss)]
    pub fn resolution_m(&self, lat: f64) -> f64 {
        2.0 * std::f64::consts::PI * 6_378_137.0 * lat.to_radians().cos() / (self.n * self.tile_px) as f64
    }
}

// ---------- rays ----------

/// Sample distances along a ray: steps of 20 m close by, then 0.4 % of the distance, so angular
/// error stays level with range.
pub fn ray_distances(max_m: f64) -> Vec<f64> {
    let (start_m, floor_step_m, growth) = (80.0, 20.0, 0.004);
    let mut out = vec![start_m];
    while out[out.len() - 1] < max_m {
        let last = out[out.len() - 1];
        let step = last * growth;
        out.push(last + if step > floor_step_m { step } else { floor_step_m });
    }
    let n = out.len();
    out[n - 1] = max_m;
    out
}

/// `count` azimuths across `span` degrees from `start`: the centres of equal cells.
#[allow(clippy::cast_precision_loss)]
pub fn azimuth_grid(start: f64, span: f64, count: usize) -> Vec<f64> {
    let step = span / count as f64;
    (0..count).map(|i| npy::rem(start + (i as f64 + 0.5) * step, 360.0)).collect()
}

/// The angle above the observer's horizontal of a point `height` m above sea level at ground
/// distance `dist`, seen from `eye` m above sea level, on the refraction-adjusted sphere.
pub fn elevation_angle(height: f64, eye: f64, dist: f64) -> f64 {
    let delta = dist / EFFECTIVE_RADIUS_M;
    let r = EFFECTIVE_RADIUS_M + height;
    (r * delta.cos() - (EFFECTIVE_RADIUS_M + eye)).atan2(r * delta.sin()).to_degrees()
}

/// Every sample of every ray of one view.
#[derive(Debug, Clone)]
pub struct Rays {
    pub azimuths: Vec<f64>,
    pub dist: Vec<f64>,
    /// (A, D) world fractions of every sample, row-major.
    pub fx: Vec<f64>,
    pub fy: Vec<f64>,
    /// The viewpoint's world fraction.
    pub origin: (f64, f64),
}

/// Where each ray is at each distance (great circles on the sphere), as world fractions.
pub fn rays(lat: f64, lon: f64, azimuths: &[f64], dist: &[f64]) -> Rays {
    let phi = lat.to_radians();
    let (sin_phi, cos_phi) = (phi.sin(), phi.cos());
    let lon_r = lon.to_radians();
    let per_d: Vec<(f64, f64, f64, f64)> = dist
        .iter()
        .map(|d| {
            let delta = d / EARTH_RADIUS_M;
            let (sd, cd) = (delta.sin(), delta.cos());
            (sd, cd, sin_phi * cd, cos_phi * sd)
        })
        .collect();
    let mut fx = Vec::with_capacity(azimuths.len() * dist.len());
    let mut fy = Vec::with_capacity(azimuths.len() * dist.len());
    for az in azimuths {
        let theta = az.to_radians();
        let (st, ct) = (theta.sin(), theta.cos());
        for &(sd, cd, a, b) in &per_d {
            let sin_lat = a + b * ct;
            let lat2 = sin_lat.clamp(-1.0, 1.0).asin();
            let lon2 = lon_r + (st * sd * cos_phi).atan2(cd - sin_phi * sin_lat);
            let (x, y) =
                world_fraction(lat2.to_degrees(), npy::rem(lon2.to_degrees() + 180.0, 360.0) - 180.0);
            fx.push(x);
            fy.push(y);
        }
    }
    Rays { azimuths: azimuths.to_vec(), dist: dist.to_vec(), fx, fy, origin: world_fraction(lat, lon) }
}

/// The deepest zoom at which the view needs at most `max_tiles` tiles, and those tiles.
pub fn plan_zoom(
    r: &Rays,
    max_zoom: i64,
    min_zoom: i64,
    max_tiles: i64,
) -> Result<(i64, BTreeSet<(i64, i64)>), AdapterError> {
    let cell_zoom = max_zoom + PLAN_CELLS;
    let mut fx = r.fx.clone();
    let mut fy = r.fy.clone();
    fx.push(r.origin.0);
    fy.push(r.origin.1);
    let cells = plan_cells(&fx, &fy, cell_zoom);
    let mut z = max_zoom;
    while z >= min_zoom {
        let need = tiles_needed(&cells, cell_zoom, z);
        if i64::try_from(need.len()).unwrap_or(i64::MAX) <= max_tiles {
            return Ok((z, need));
        }
        z -= 1;
    }
    Err(AdapterError::invalid_input(format!(
        "this view needs more than {max_tiles} elevation tiles even at zoom {min_zoom}; \
         shorten max_distance_km or narrow the view"
    )))
}

/// What one viewpoint sees.
#[derive(Debug, Clone)]
pub struct Horizon {
    /// (A,) ray directions.
    pub azimuths: Vec<f64>,
    /// (D,) sample distances.
    pub dist: Vec<f64>,
    /// (A, D) running maximum of the elevation angle along each ray, row-major.
    pub cover: Vec<f32>,
    /// (A,) the skyline: the largest elevation angle on each ray.
    pub elevation: Vec<f64>,
    /// (A,) how far the skyline point is.
    pub distance: Vec<f64>,
    /// (A,) the skyline point's height above sea level.
    pub height: Vec<f64>,
    /// Terrain height under the observer.
    pub ground: f64,
    /// The observer's eye above sea level.
    pub eye: f64,
}

pub fn horizon(dem: &Dem, r: &Rays, eye_height_m: f64) -> Horizon {
    let ground = f64::from(dem.sample(r.origin.0, r.origin.1));
    let eye = ground + eye_height_m;
    let d_len = r.dist.len();
    let a_len = r.azimuths.len();
    let mut cover = Vec::with_capacity(a_len * d_len);
    let (mut elevation, mut distance, mut height) =
        (Vec::with_capacity(a_len), Vec::with_capacity(a_len), Vec::with_capacity(a_len));
    let mut angles = vec![0.0; d_len];
    let mut heights = vec![0.0; d_len];
    for a in 0..a_len {
        for d in 0..d_len {
            let i = a * d_len + d;
            heights[d] = f64::from(dem.sample(r.fx[i], r.fy[i]));
            angles[d] = elevation_angle(heights[d], eye, r.dist[d]);
        }
        let best = npy::argmax(&angles);
        let mut run = f64::NEG_INFINITY;
        for (d, &v) in angles.iter().enumerate() {
            // np.maximum.accumulate: NaN carries on.
            run = if d == 0 || v.is_nan() || v > run { v } else { run };
            #[allow(clippy::cast_possible_truncation)]
            cover.push(run as f32);
        }
        elevation.push(angles[best]);
        distance.push(r.dist[best]);
        height.push(heights[best]);
    }
    Horizon {
        azimuths: r.azimuths.clone(),
        dist: r.dist.clone(),
        cover,
        elevation,
        distance,
        height,
        ground,
        eye,
    }
}

// ---------- a traced skyline ----------

/// A skyline traced on a picture, as angles from the optical axis.
///
/// `trace` is [x, y] points in the picture, each 0..1 from the top-left corner. `fov` is the
/// picture's horizontal field of view and `aspect` its width / height. Up to 120° the picture is
/// taken as a level pinhole view; wider, as a panorama with azimuth linear in x.
/// Returns (azimuth offsets, elevations), ordered left to right.
pub fn trace_angles(trace: &[[f64; 2]], fov: f64, aspect: f64) -> (Vec<f64>, Vec<f64>) {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    for p in trace {
        if !pts.iter().any(|q| q[0] == p[0] && q[1] == p[1]) {
            pts.push(*p);
        }
    }
    pts.sort_by(|a, b| {
        a[0].partial_cmp(&b[0])
            .unwrap_or(Ordering::Equal)
            .then(a[1].partial_cmp(&b[1]).unwrap_or(Ordering::Equal))
    });
    let mut az = Vec::with_capacity(pts.len());
    let mut el = Vec::with_capacity(pts.len());
    let pinhole = fov <= 120.0;
    let f = 0.5 / (fov.to_radians() / 2.0).tan();
    for p in &pts {
        let (u, v) = (p[0] - 0.5, (0.5 - p[1]) / aspect);
        if pinhole {
            az.push(u.atan2(f).to_degrees());
            el.push(v.atan2(u.hypot(f)).to_degrees());
        } else {
            az.push(u * fov);
            el.push(v * fov);
        }
    }
    // np.unique(az, return_index=True): sorted, each value's first occurrence.
    let mut order: Vec<usize> = (0..az.len()).collect();
    order.sort_by(|&i, &j| az[i].partial_cmp(&az[j]).unwrap_or(Ordering::Equal).then(i.cmp(&j)));
    let (mut uaz, mut uel) = (Vec::new(), Vec::new());
    for i in order {
        if uaz.last() != Some(&az[i]) {
            uaz.push(az[i]);
            uel.push(el[i]);
        }
    }
    (uaz, uel)
}

/// How well a traced skyline lies on a viewpoint's skyline, at the best heading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    /// Degrees, after removing the vertical offset.
    pub rmse: f64,
    /// 0..1: 1 - rmse / the trace's own relief; 0 for a featureless trace.
    pub score: f64,
    /// The camera heading that fits best.
    pub heading: f64,
    /// Degrees the trace sits above the terrain: the camera's pitch, roughly.
    pub vertical_offset: f64,
    /// The field of view that fitted.
    pub fov: f64,
}

/// How [`fit_trace`] slides the trace.
#[derive(Debug, Clone, Copy)]
pub struct FitOptions {
    pub step: f64,
    pub full_circle: bool,
    pub fov: f64,
    pub aspect: f64,
    pub heading: Option<f64>,
    pub tolerance: f64,
    pub fov_tolerance: f64,
}

/// Slide the trace along the skyline in `step`-degree shifts (the skyline's own spacing) and keep
/// the heading, within `tolerance` of `heading`, where it lies closest. The trace may sit higher or
/// lower as a whole (the camera's pitch is unknown); only its shape counts.
#[allow(clippy::cast_precision_loss, clippy::cast_sign_loss, clippy::cast_possible_truncation)]
pub fn fit_trace(h: &Horizon, trace: &[[f64; 2]], o: &FitOptions) -> Result<Fit, AdapterError> {
    let mut best: Option<Fit> = None;
    let scales = if o.fov_tolerance <= 0.0 {
        vec![1.0]
    } else {
        npy::linspace(1.0 - o.fov_tolerance, 1.0 + o.fov_tolerance, 5)
    };
    let start = npy::rem(h.azimuths[0] - o.step / 2.0, 360.0);
    let sky = &h.elevation;
    for scale in scales {
        let (az, el) = trace_angles(trace, o.fov * scale, o.aspect);
        let (first, last) = (az[0], az[az.len() - 1]);
        let n = npy::round_int((last - first) / o.step).max(2) as usize;
        if n > sky.len() {
            continue;
        }
        let wanted: Vec<f64> = (0..n).map(|i| first + (i as f64 + 0.5) * (last - first) / n as f64).collect();
        let t = npy::interp(&wanted, &az, &el);
        let t_mean = npy::mean(&t);
        let t0: Vec<f64> = t.iter().map(|v| v - t_mean).collect();
        let relief = npy::mean(&t0.iter().map(|v| v * v).collect::<Vec<_>>()).sqrt();
        let mut line = sky.clone();
        if o.full_circle {
            line.extend_from_slice(&sky[..n - 1]);
        }
        let count = line.len() - n + 1;
        let mut sq = vec![0.0; n];
        let mut best_k: Option<(usize, f64, f64, f64)> = None; // index, rmse, offset, heading
        for i in 0..count {
            let window = &line[i..i + n];
            let offset = npy::mean(window);
            for j in 0..n {
                let d = window[j] - offset - t0[j];
                sq[j] = d * d;
            }
            let mut rmse = npy::mean(&sq).sqrt();
            let heading = npy::rem(start + i as f64 * o.step - first, 360.0);
            if let Some(want) = o.heading {
                let off = (npy::rem(heading - want + 180.0, 360.0) - 180.0).abs();
                if off.partial_cmp(&(o.tolerance + o.step)).is_none_or(std::cmp::Ordering::is_gt) {
                    rmse = f64::INFINITY;
                }
            }
            // np.argmin: the first smallest (a NaN, if any, wins).
            let better = match best_k {
                None => true,
                Some((_, r, _, _)) => !r.is_nan() && (rmse.is_nan() || rmse < r),
            };
            if better {
                best_k = Some((i, rmse, offset, heading));
            }
        }
        let Some((_, rmse, offset, heading)) = best_k else { continue };
        if !rmse.is_finite() {
            continue;
        }
        if best.is_none_or(|b| rmse < b.rmse) {
            let score = if relief < 0.05 { 0.0 } else { (1.0 - rmse / relief).max(0.0) };
            best = Some(Fit { rmse, score, heading, vertical_offset: t_mean - offset, fov: o.fov * scale });
        }
    }
    best.ok_or_else(|| {
        AdapterError::invalid_input("the traced skyline is wider than the view it is compared with")
    })
}
