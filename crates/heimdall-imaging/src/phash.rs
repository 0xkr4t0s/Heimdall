//! Perceptual hash (pHash) of images, as `imagehash.phash` computes it (port of
//! `heimdall.core.imaging`).
//!
//! Used at capture for every image evidence item (`evidence.item.phash`, 03 §4), by keyframe
//! de-duplication (MV-002) and by fusion (MV-004).
//!
//! Grey (Pillow's `convert("L")`), Pillow's Lanczos resize to 32x32, 2-D DCT-II, keep the top-left
//! 8x8 low frequencies, and set a bit for every coefficient above their median. A positive scale
//! factor per axis doesn't change which coefficients exceed the median, so the DCT is left unscaled.
//! Near-duplicates differ in a few bits (MV-002 drops frames ≤ 6 apart).

use std::path::Path;
use std::sync::OnceLock;

use crate::decode::{self, DecodeError, PILLOW_MAX_IMAGE_PIXELS};
use crate::resample::lanczos_u8;

/// Bits per side of the hash: 8x8 = 64 bits.
pub const HASH_SIZE: usize = 8;
/// Side of the grey picture the DCT reads.
pub const SAMPLE: usize = HASH_SIZE * 4;

/// Pillow refuses to open an image above twice its pixel limit (`DecompressionBombError`).
pub(crate) const PHASH_MAX_PIXELS: u64 = 2 * PILLOW_MAX_IMAGE_PIXELS;

fn dct_matrix() -> &'static [[f64; SAMPLE]; SAMPLE] {
    static MATRIX: OnceLock<[[f64; SAMPLE]; SAMPLE]> = OnceLock::new();
    MATRIX.get_or_init(|| {
        let mut m = [[0.0; SAMPLE]; SAMPLE];
        for (k, row) in m.iter_mut().enumerate() {
            for (i, cell) in row.iter_mut().enumerate() {
                // numpy's order: pi * k * (2i + 1) / (2n)
                *cell = (std::f64::consts::PI * k as f64 * (2 * i + 1) as f64 / (2 * SAMPLE) as f64).cos();
            }
        }
        m
    })
}

/// The 32x32 grey picture the DCT reads (`img.convert("L").resize((32, 32), LANCZOS)`).
pub fn grey32(raw: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let decoded = decode::decode(raw, PHASH_MAX_PIXELS)?;
    let (w, h) = (decoded.image.width() as usize, decoded.image.height() as usize);
    Ok(lanczos_u8(&decode::grey(&decoded.image), w, h, 1, SAMPLE, SAMPLE))
}

/// 64-bit pHash of an encoded image as 16 lowercase hex digits.
pub fn phash(raw: &[u8]) -> Result<String, DecodeError> {
    Ok(hash_grey32(&grey32(raw)?))
}

/// [`phash`] of a file.
pub fn phash_path(path: &Path) -> Result<String, DecodeError> {
    let raw = std::fs::read(path).map_err(|err| DecodeError::Corrupt(err.to_string()))?;
    phash(&raw)
}

/// The pHash, or `None` for what can't be decoded (SVG, corrupt or oversized images).
pub fn phash_or_none(raw: &[u8]) -> Option<String> {
    phash(raw).ok()
}

/// `matrix @ pixels @ matrix.T` as numpy computes it, so that coefficients that are zero in exact
/// arithmetic (flat images, constant rows) round to the same tiny values and land on the same side of
/// the median. numpy hands both products to OpenBLAS: the first is a plain `gemm` whose kernel adds
/// each product in order with a fused multiply-add; the second multiplies by a transposed view, and
/// the kernel for that keeps eight lanes (k mod 8) and adds them pairwise. Those are the kernels of the
/// AVX-512 machine the fixtures were written on; on another CPU numpy's own hash of a flat image may
/// differ, while every image with real low-frequency content hashes the same everywhere.
fn hash_grey32(pixels: &[u8]) -> String {
    let m = dct_matrix();
    // (M @ P), only the first HASH_SIZE rows are needed
    let mut mp = [[0.0_f64; SAMPLE]; HASH_SIZE];
    for (u, row) in mp.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..SAMPLE).fold(0.0, |acc, i| m[u][i].mul_add(f64::from(pixels[i * SAMPLE + j]), acc));
        }
    }
    // (M @ P) @ M.T, top-left HASH_SIZE x HASH_SIZE
    let mut low = [0.0_f64; HASH_SIZE * HASH_SIZE];
    for u in 0..HASH_SIZE {
        for v in 0..HASH_SIZE {
            let mut lanes = [0.0_f64; 8];
            for j in 0..SAMPLE {
                lanes[j % 8] = mp[u][j].mul_add(m[v][j], lanes[j % 8]);
            }
            let [a, b, c, d, e, f, g, h] = lanes;
            low[u * HASH_SIZE + v] = ((a + b) + (c + d)) + ((e + f) + (g + h));
        }
    }
    let mut sorted = low;
    sorted.sort_by(f64::total_cmp);
    let half = sorted.len() / 2;
    let median = (sorted[half - 1] + sorted[half]) / 2.0;
    let bits = low.iter().fold(0_u64, |acc, &c| (acc << 1) | u64::from(c > median));
    format!("{bits:016x}")
}

/// A hash that isn't hex digits.
#[derive(Debug, thiserror::Error)]
#[error("not a perceptual hash: {0:?}")]
pub struct InvalidHash(pub String);

/// Hamming distance between two hashes from [`phash`].
pub fn distance(a: &str, b: &str) -> Result<u32, InvalidHash> {
    let parse = |s: &str| u64::from_str_radix(s, 16).map_err(|_| InvalidHash(s.to_owned()));
    Ok((parse(a)? ^ parse(b)?).count_ones())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_differing_bits() {
        assert_eq!(distance("0000000000000000", "ffffffffffffffff").ok(), Some(64));
        assert_eq!(distance("8000000000000001", "0000000000000000").ok(), Some(2));
        assert!(distance("xyz", "00").is_err());
    }

    #[test]
    fn undecodable_bytes_have_no_hash() {
        assert_eq!(phash_or_none(b"not an image"), None);
        assert_eq!(phash_or_none(b""), None);
    }
}
