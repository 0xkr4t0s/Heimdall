//! An RGB image written as Pillow 12's PNG writer writes it (`Image.save(out, format="PNG")` with no
//! options): IHDR, the pixels in IDAT chunks of at most 65,536 bytes (`ImageFile.MAXBLOCK`, the
//! encoder's buffer), IEND.
//!
//! Each row is filtered as `libImaging/ZipEncode.c` filters it: no filter, Up, Sub ("Prior") and
//! Paeth are tried in that order and the first with the least sum of distances from zero wins
//! (Average only with `optimize`). The rows go to deflate with Pillow's settings: level 6
//! (`Z_DEFAULT_COMPRESSION`), window 15, memory level 9, `Z_FILTERED`. The deflate here is zlib-rs
//! (zlib-ng's, in safe Rust); Pillow's is whichever zlib its build links, so the filtered rows
//! are Pillow's byte for byte and the compressed bytes may not be.

use zlib_rs::{DeflateConfig, Method, Strategy, compress_bound, compress_slice};

/// Pillow's encoder buffer, so the size of each full IDAT chunk.
const IDAT_MAX: usize = 65_536;

/// The sum of distances from zero that `ZipEncode.c` scores a filtered row with.
fn score(row: &[u8]) -> u64 {
    row.iter().map(|&v| u64::from(if v < 128 { v } else { 0_u8.wrapping_sub(v) })).sum()
}

/// One row filtered as Pillow picks: the filter byte, then the filtered bytes.
fn filter_row(row: &[u8], previous: &[u8], bpp: usize, out: &mut Vec<u8>) {
    let n = row.len();
    let mut best: Vec<u8> = Vec::with_capacity(n + 1);
    best.push(0);
    best.extend_from_slice(row);
    let mut sum = score(row);

    if sum > 0 {
        let up: Vec<u8> = row.iter().zip(previous).map(|(&v, &p)| v.wrapping_sub(p)).collect();
        let s = score(&up);
        if s < sum {
            best.clear();
            best.push(2);
            best.extend_from_slice(&up);
            sum = s;
        }
    }
    if sum > 0 {
        let prior: Vec<u8> =
            (0..n).map(|i| if i < bpp { row[i] } else { row[i].wrapping_sub(row[i - bpp]) }).collect();
        let s = score(&prior);
        if s < sum {
            best.clear();
            best.push(1);
            best.extend_from_slice(&prior);
            sum = s;
        }
    }
    if sum > 0 {
        let paeth: Vec<u8> = (0..n)
            .map(|i| {
                if i < bpp {
                    return row[i].wrapping_sub(previous[i]);
                }
                let a = i32::from(row[i - bpp]);
                let b = i32::from(previous[i]);
                let c = i32::from(previous[i - bpp]);
                let pa = (b - c).abs();
                let pb = (a - c).abs();
                let pc = (a + b - 2 * c).abs();
                let predictor = if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a byte
                let predictor = predictor as u8;
                row[i].wrapping_sub(predictor)
            })
            .collect();
        if score(&paeth) < sum {
            best.clear();
            best.push(4);
            best.extend_from_slice(&paeth);
        }
    }
    out.extend_from_slice(&best);
}

/// The rows of an 8-bit RGB image (`pixels`, `width`×`height`) filtered as Pillow filters them:
/// what the IDAT chunks hold once decompressed.
pub fn filtered_rows(pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = width * 3;
    let mut out = Vec::with_capacity(height * (stride + 1));
    let black = vec![0_u8; stride];
    let mut previous: &[u8] = &black;
    for row in pixels.chunks_exact(stride).take(height) {
        filter_row(row, previous, 3, &mut out);
        previous = row;
    }
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    #[allow(clippy::cast_possible_truncation)] // a chunk is at most IDAT_MAX bytes
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = zlib_rs::crc32::crc32(zlib_rs::crc32::crc32(0, kind), data);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// The PNG file of an 8-bit RGB image.
pub fn write_rgb(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    let rows = filtered_rows(pixels, width as usize, height as usize);
    let config = DeflateConfig {
        level: 6,
        method: Method::Deflated,
        window_bits: 15,
        mem_level: 9,
        strategy: Strategy::Filtered,
    };
    let mut buf = vec![0_u8; compress_bound(rows.len())];
    let (compressed, _) = compress_slice(&mut buf, &rows, config);

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    for part in compressed.chunks(IDAT_MAX) {
        chunk(&mut out, b"IDAT", part);
    }
    chunk(&mut out, b"IEND", b"");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grey_image_reads_back() {
        let pixels = vec![128_u8; 5 * 4 * 3];
        let png = write_rgb(&pixels, 5, 4);
        let img = image::load_from_memory(&png).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(img.to_rgb8().into_raw(), pixels);
    }

    #[test]
    fn rows_pick_pillows_filters() {
        // A black row is scored 0 with no filter; a ramp scores less as Sub; a repeat takes Up.
        let row: Vec<u8> = (0..6).map(|i| i * 10).collect();
        let mut pixels = vec![0_u8; 6];
        pixels.extend(&row);
        pixels.extend(&row);
        let rows = filtered_rows(&pixels, 2, 3);
        assert_eq!(rows[0], 0);
        assert_eq!(rows[7], 1);
        assert_eq!(rows[14], 2);
    }
}
