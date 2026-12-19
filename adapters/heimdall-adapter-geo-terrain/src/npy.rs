//! The Python and numpy behaviours the skyline's numbers depend on, to the last bit.
//!
//! numpy's float64 maths calls the C library (glibc) where the CPU has no AVX-512, and so does Rust's
//! `f64`, except `asinh`, which Rust computes itself: [`asinh`] is glibc's. Sums and means are
//! numpy's pairwise summation, `%` is Python's and numpy's (the divisor's sign), rounding is Python's
//! `round()` and numpy's `rint`, and [`interp`], [`linspace`] are numpy's.

/// numpy's float `%` (`np.remainder`) and Python's: the result takes the divisor's sign.
pub fn rem(a: f64, b: f64) -> f64 {
    let m = a % b;
    if m != 0.0 { if (b < 0.0) != (m < 0.0) { m + b } else { m } } else { 0.0_f64.copysign(b) }
}

/// Python's `a // b` for floats.
pub fn floordiv(a: f64, b: f64) -> f64 {
    let m = a % b;
    let mut div = (a - m) / b;
    if m != 0.0 && ((b < 0.0) != (m < 0.0)) {
        div -= 1.0;
    }
    if div != 0.0 {
        let mut floor = div.floor();
        if div - floor > 0.5 {
            floor += 1.0;
        }
        floor
    } else {
        0.0_f64.copysign(a / b)
    }
}

/// Python's `%` for ints, by a positive divisor.
pub fn irem(a: i64, b: i64) -> i64 {
    a.rem_euclid(b)
}

/// Python's `round(x, ndigits)`: the double nearest the decimal rounded half to even on the exact
/// binary value. Rust's fixed-precision formatting rounds the exact value that way too.
pub fn round(x: f64, ndigits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}

/// Python's `round(x)`: the nearest integer, halves to even.
#[allow(clippy::cast_possible_truncation)]
pub fn round_int(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `float(np.sum(values))` for a contiguous float64 array: numpy's pairwise summation.
pub fn sum(values: &[f64]) -> f64 {
    const BLOCK: usize = 128;
    let n = values.len();
    if n < 8 {
        let mut res = -0.0;
        for v in values {
            res += v;
        }
        res
    } else if n <= BLOCK {
        let mut r = [0.0; 8];
        r.copy_from_slice(&values[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for (j, acc) in r.iter_mut().enumerate() {
                *acc += values[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += values[i];
            i += 1;
        }
        res
    } else {
        let mut half = n / 2;
        half -= half % 8;
        sum(&values[..half]) + sum(&values[half..])
    }
}

/// `np.mean(values)` of a float64 array.
#[allow(clippy::cast_precision_loss)]
pub fn mean(values: &[f64]) -> f64 {
    sum(values) / values.len() as f64
}

/// `np.linspace(start, stop, num)`.
#[allow(clippy::cast_precision_loss)]
pub fn linspace(start: f64, stop: f64, num: usize) -> Vec<f64> {
    if num == 0 {
        return Vec::new();
    }
    let div = if num > 1 { (num - 1) as f64 } else { 1.0 };
    let delta = stop - start;
    let step = delta / div;
    let mut out: Vec<f64> = (0..num)
        .map(|i| {
            let i = i as f64;
            if step == 0.0 { i / div * delta + start } else { i * step + start }
        })
        .collect();
    if num > 1 {
        out[num - 1] = stop;
    }
    out
}

/// `np.interp(x, xp, fp)` for an increasing `xp`.
pub fn interp(x: &[f64], xp: &[f64], fp: &[f64]) -> Vec<f64> {
    let n = xp.len();
    let (left, right) = (fp[0], fp[n - 1]);
    if n == 1 {
        return x
            .iter()
            .map(|&v| {
                if v.is_nan() {
                    v
                } else if v < xp[0] {
                    left
                } else if v > xp[0] {
                    right
                } else {
                    fp[0]
                }
            })
            .collect();
    }
    x.iter()
        .map(|&v| {
            if v.is_nan() {
                return v;
            }
            if v < xp[0] {
                return left;
            }
            if v > xp[n - 1] {
                return right;
            }
            let j = xp.partition_point(|&p| p <= v) - 1;
            if j == n - 1 || xp[j] == v {
                return fp[j];
            }
            let slope = (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]);
            let mut res = slope * (v - xp[j]) + fp[j];
            if res.is_nan() {
                res = slope * (v - xp[j + 1]) + fp[j + 1];
                if res.is_nan() && fp[j] == fp[j + 1] {
                    res = fp[j];
                }
            }
            res
        })
        .collect()
}

/// glibc's `asinh` (`sysdeps/ieee754/dbl-64/s_asinh.c`), on the C library's `log` and `log1p`, which
/// is what numpy's `arcsinh` gives without AVX-512.
pub fn asinh(x: f64) -> f64 {
    let ix = (x.to_bits() >> 32) as u32 & 0x7fff_ffff;
    if ix < 0x3e30_0000 {
        return x; // |x| < 2^-28
    }
    let xa = x.abs();
    let w = if ix > 0x41b0_0000 {
        if ix >= 0x7ff0_0000 {
            return x + x; // inf or NaN
        }
        xa.ln() + std::f64::consts::LN_2
    } else if ix > 0x4000_0000 {
        (2.0 * xa + 1.0 / ((xa * xa + 1.0).sqrt() + xa)).ln()
    } else {
        let t = xa * xa;
        (xa + t / (1.0 + (1.0 + t).sqrt())).ln_1p()
    };
    w.copysign(x)
}

/// The index of the first largest value (`np.argmax`, no NaN).
pub fn argmax(values: &[f64]) -> usize {
    let mut best = 0;
    for (i, v) in values.iter().enumerate() {
        if *v > values[best] {
            best = i;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_mod_and_floordiv() {
        assert_eq!(rem(-1.0, 360.0), 359.0);
        assert_eq!(rem(361.0, 360.0), 1.0);
        assert_eq!(floordiv(360.0, 30.0), 12.0);
        assert_eq!(floordiv(59.999, 5.0), 11.0);
        assert_eq!(irem(-1, 8), 7);
        assert_eq!(irem(9, 8), 1);
    }

    #[test]
    fn round_is_pythons() {
        assert_eq!(round(2.675, 2), 2.67);
        assert_eq!(round(0.125, 2), 0.12);
        assert_eq!(round_int(2.5), 2);
        assert_eq!(round_int(3.5), 4);
    }

    #[test]
    fn pairwise_sum_matches_naive_on_small_arrays() {
        let v: Vec<f64> = (0..300).map(f64::from).collect();
        assert_eq!(sum(&v), 44850.0);
        assert_eq!(linspace(0.0, 1.0, 5), vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(interp(&[0.5, 2.0, -1.0], &[0.0, 1.0], &[0.0, 10.0]), vec![5.0, 10.0, 0.0]);
    }
}
