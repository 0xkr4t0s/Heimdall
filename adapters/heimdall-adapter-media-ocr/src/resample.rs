//! Pillow's Lanczos resize for 8-bit images (`Image.resize(..., Image.Resampling.LANCZOS)`), so the
//! image Tesseract reads has the reference's pixels. A copy of the part of `heimdall-imaging`'s
//! `resample.rs` (a port of `libImaging/Resample.c`) that enlarging needs: that module is private to
//! its crate, and one card works in one crate. Enlarging never takes Pillow 12's height-first path
//! (only for shrinking very tall images), so only the one-pass resize is here.

/// Enlarge (or resize) interleaved 8-bit pixels with `channels` bands from `w`×`h` to `out_w`×`out_h`.
pub fn resize_lanczos(
    src: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    out_w: usize,
    out_h: usize,
) -> Vec<u8> {
    resize_once(src, w, h, channels, out_w, out_h, [0.0, 0.0, w as f64, h as f64])
}

const PRECISION_BITS: u32 = 32 - 8 - 2;
const LANCZOS_SUPPORT: f64 = 3.0;

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x * std::f64::consts::PI;
    x.sin() / x
}

fn lanczos(x: f64) -> f64 {
    if (-3.0..3.0).contains(&x) { sinc(x) * sinc(x / 3.0) } else { 0.0 }
}

/// Per output pixel: the first input pixel, how many it reads, and the fixed-point weights.
struct Coeffs {
    ksize: usize,
    bounds: Vec<(usize, usize)>,
    weights: Vec<i32>,
}

/// `precompute_coeffs` followed by `normalize_coeffs_8bpc`, for the box `in0..in1` of the input.
fn coeffs(in_size: usize, in0: f64, in1: f64, out_size: usize) -> Coeffs {
    let scale = (in1 - in0) / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = LANCZOS_SUPPORT * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut bounds = Vec::with_capacity(out_size);
    let mut weights = vec![0_i32; out_size * ksize];
    let mut k = vec![0.0_f64; ksize];
    for xx in 0..out_size {
        let center = in0 + (xx as f64 + 0.5) * scale;
        let ss = 1.0 / filterscale;
        // C's (int) cast truncates toward zero.
        let xmin = ((center - support + 0.5) as i64).max(0);
        let xmax = ((center + support + 0.5) as i64).min(in_size as i64) - xmin;
        let xmax = xmax.max(0) as usize;
        let mut ww = 0.0;
        for (x, slot) in k.iter_mut().enumerate().take(xmax) {
            let w = lanczos((x as f64 + xmin as f64 - center + 0.5) * ss);
            *slot = w;
            ww += w;
        }
        for (x, slot) in k.iter().enumerate() {
            let value = if x < xmax && ww != 0.0 {
                slot / ww
            } else if x < xmax {
                *slot
            } else {
                0.0
            };
            let scaled = value * f64::from(1_u32 << PRECISION_BITS);
            weights[xx * ksize + x] =
                if value < 0.0 { (-0.5 + scaled) as i32 } else { (0.5 + scaled) as i32 };
        }
        bounds.push((xmin as usize, xmax));
    }
    Coeffs { ksize, bounds, weights }
}

fn clip8(value: i64) -> u8 {
    if value >= (1_i64 << PRECISION_BITS << 8) {
        255
    } else if value <= 0 {
        0
    } else {
        (value >> PRECISION_BITS) as u8
    }
}

/// Pillow's `ImagingResample`: horizontal pass, then vertical pass.
fn resize_once(
    src: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    out_w: usize,
    out_h: usize,
    region: [f64; 4],
) -> Vec<u8> {
    debug_assert_eq!(src.len(), w * h * channels);
    // The box is a C `float` in Pillow.
    let [x0, y0, x1, y1] = region.map(|v| v as f32 as f64);
    let need_horizontal = out_w != w || x0 != 0.0 || x1 != out_w as f64;
    let need_vertical = out_h != h || y0 != 0.0 || y1 != out_h as f64;
    if !need_horizontal && !need_vertical {
        return src.to_vec();
    }
    let horiz = coeffs(w, x0, x1, out_w);
    let mut vert = coeffs(h, y0, y1, out_h);

    let (mut cur, mut cur_w) = (src.to_vec(), w);
    if need_horizontal {
        // Only the rows the vertical pass reads, as Pillow does.
        let first = vert.bounds[0].0;
        let last = vert.bounds[out_h - 1].0 + vert.bounds[out_h - 1].1;
        for bound in &mut vert.bounds {
            bound.0 -= first;
        }
        let rows = last - first;
        let mut out = vec![0_u8; rows * out_w * channels];
        for yy in 0..rows {
            let row = &src[(yy + first) * w * channels..(yy + first + 1) * w * channels];
            for xx in 0..out_w {
                let (xmin, xmax) = horiz.bounds[xx];
                let k = &horiz.weights[xx * horiz.ksize..xx * horiz.ksize + xmax];
                for c in 0..channels {
                    let mut ss = 1_i64 << (PRECISION_BITS - 1);
                    for (x, weight) in k.iter().enumerate() {
                        ss += i64::from(row[(x + xmin) * channels + c]) * i64::from(*weight);
                    }
                    out[(yy * out_w + xx) * channels + c] = clip8(ss);
                }
            }
        }
        cur = out;
        cur_w = out_w;
    }
    if !need_vertical {
        return cur;
    }
    let mut out = vec![0_u8; out_h * cur_w * channels];
    for yy in 0..out_h {
        let (ymin, ymax) = vert.bounds[yy];
        let k = &vert.weights[yy * vert.ksize..yy * vert.ksize + ymax];
        for xx in 0..cur_w {
            for c in 0..channels {
                let mut ss = 1_i64 << (PRECISION_BITS - 1);
                for (y, weight) in k.iter().enumerate() {
                    ss += i64::from(cur[((y + ymin) * cur_w + xx) * channels + c]) * i64::from(*weight);
                }
                out[(yy * cur_w + xx) * channels + c] = clip8(ss);
            }
        }
    }
    out
}
