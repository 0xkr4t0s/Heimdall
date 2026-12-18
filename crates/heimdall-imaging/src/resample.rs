//! Pillow's Lanczos resize for 8-bit images (`Image.resize(..., Image.Resampling.LANCZOS)`), ported
//! from `libImaging/Resample.c` so the pixels come out the same: the same support, coefficient
//! rounding to 22-bit fixed point, horizontal pass first (height first for very tall, narrow images, as
//! `Image.resize` orders it), and the same clipping.
//!
//! [`reduce`] is Pillow's `Image.reduce` (`libImaging/Reduce.c`), which `thumbnail` runs first when
//! it shrinks by more than twice its `reducing_gap`.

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

/// Resize interleaved 8-bit pixels with `channels` bands from `w`×`h` to `out_w`×`out_h`.
pub(crate) fn lanczos_u8(
    src: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    out_w: usize,
    out_h: usize,
) -> Vec<u8> {
    lanczos_u8_box(src, w, h, channels, out_w, out_h, [0.0, 0.0, w as f64, h as f64])
}

/// [`lanczos_u8`] reading only the box `[x0, y0, x1, y1]` of the input (Pillow's `box` argument).
///
/// As `Image.resize` does since Pillow 12: an image more than 100 times as tall as it is wide that
/// gets shorter is resized in height first and in width after, as two separate resizes. Every other
/// image goes through one resize, horizontal pass first.
pub(crate) fn lanczos_u8_box(
    src: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    out_w: usize,
    out_h: usize,
    region: [f64; 4],
) -> Vec<u8> {
    if h > w * 100 && out_h < h {
        let [x0, y0, x1, y1] = region;
        let shorter = resize_once(src, w, h, channels, w, out_h, [0.0, y0, w as f64, y1]);
        return resize_once(&shorter, w, out_h, channels, out_w, out_h, [x0, 0.0, x1, out_h as f64]);
    }
    resize_once(src, w, h, channels, out_w, out_h, region)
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

/// Pillow's `division_UINT32(divider, 8)`: 2^32 / (256 * divider), divided in single precision.
fn reduce_multiplier(divider: usize) -> u64 {
    let max_dividend = (256 * divider) as f32;
    (4_294_967_296.0_f32 / max_dividend) as u64
}

/// `Image.reduce((fx, fy))` of the whole image: each output pixel is the rounded mean of its block,
/// the blocks at the right and bottom edges being smaller. Returns the pixels and their size.
pub(crate) fn reduce(
    src: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    fx: usize,
    fy: usize,
) -> (Vec<u8>, usize, usize) {
    let (out_w, out_h) = (w.div_ceil(fx), h.div_ceil(fy));
    let mut out = vec![0_u8; out_w * out_h * channels];
    for y in 0..out_h {
        let rows = y * fy..((y + 1) * fy).min(h);
        for x in 0..out_w {
            let cols = x * fx..((x + 1) * fx).min(w);
            let count = rows.len() * cols.len();
            let multiplier = reduce_multiplier(count);
            for c in 0..channels {
                let mut ss = (count / 2) as u64;
                for yy in rows.clone() {
                    for xx in cols.clone() {
                        ss += u64::from(src[(yy * w + xx) * channels + c]);
                    }
                }
                // UINT32 arithmetic in Pillow; the product stays below 2^32.
                out[(y * out_w + x) * channels + c] = (((ss * multiplier) & 0xFFFF_FFFF) >> 24) as u8;
            }
        }
    }
    (out, out_w, out_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values from Pillow 12.3 (`Image.frombytes("L", (2, h), ...).resize((3, 5), LANCZOS)`).
    #[test]
    fn an_image_over_100_times_taller_than_wide_is_resized_in_height_first() {
        let picture = |h: usize| -> Vec<u8> {
            (0..h).flat_map(|y| (0..2).map(move |x| ((x * 91 + y * y * 37) % 256) as u8)).collect()
        };
        // 201 rows: over the limit, height first.
        assert_eq!(
            lanczos_u8(&picture(201), 2, 201, 1, 3, 5),
            [117, 122, 126, 128, 119, 109, 119, 121, 123, 110, 124, 138, 125, 118, 111]
        );
        // 200 rows: one resize, horizontal pass first.
        assert_eq!(
            lanczos_u8(&picture(200), 2, 200, 1, 3, 5),
            [117, 122, 126, 127, 119, 111, 119, 122, 124, 110, 125, 139, 126, 119, 111]
        );
    }

    #[test]
    fn same_size_is_a_copy() {
        let src: Vec<u8> = (0..=255).collect();
        assert_eq!(lanczos_u8(&src, 16, 16, 1, 16, 16), src);
    }

    #[test]
    fn a_flat_image_stays_flat() {
        let src = vec![77_u8; 50 * 30 * 3];
        let out = lanczos_u8(&src, 50, 30, 3, 32, 32);
        assert!(out.iter().all(|&v| v == 77));
        let up = lanczos_u8(&src, 50, 30, 3, 101, 7);
        assert!(up.iter().all(|&v| v == 77));
    }

    #[test]
    fn reduce_averages_blocks_with_smaller_edges() {
        let src: Vec<u8> = vec![0, 10, 20, 30, 40, 50, 60, 70, 80];
        let (out, w, h) = reduce(&src, 3, 3, 1, 2, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(out, vec![20, 35, 65, 80]); // (0+10+30+40)/4, (20+50)/2, (60+70)/2, 80
        assert_eq!(reduce_multiplier(4), 1 << 22);
    }

    #[test]
    fn weights_sum_to_one_in_fixed_point() {
        for (inp, out) in [(100, 32), (32, 32), (7, 32), (1000, 3)] {
            let c = coeffs(inp, 0.0, inp as f64, out);
            for xx in 0..out {
                let (_, n) = c.bounds[xx];
                let sum: i64 = c.weights[xx * c.ksize..xx * c.ksize + n].iter().map(|&w| i64::from(w)).sum();
                assert!((sum - (1 << PRECISION_BITS)).abs() <= n as i64, "{inp}->{out} at {xx}: {sum}");
            }
        }
    }
}
