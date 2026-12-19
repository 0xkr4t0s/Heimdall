//! The mosaic: each tile opened and converted as Pillow does, laid on a grey canvas, written as
//! Pillow writes a PNG (the reference's `stitch`).

use std::io::Cursor;

use heimdall_imaging::PILLOW_MAX_IMAGE_PIXELS;
use image::{DynamicImage, ImageFormat, ImageReader};

use crate::png::write_rgb;
use crate::resample::lanczos_u8;

/// The side of a tile in the mosaic, in pixels.
pub const TILE_PX: usize = 256;
/// The colour of a tile the source doesn't have or that can't be read.
pub const MISSING_GREY: [u8; 3] = [128, 128, 128];
/// The most pixels a tile may have before the run is refused (4096×4096).
const MAX_TILE_PIXELS: u64 = 4096 * 4096;

/// A tile bigger than 4096×4096: the reference raises `InvalidInput("imagery tile too large")`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileTooLarge;

/// Whether an end-of-image marker follows the first scan: Pillow refuses a JPEG cut off before it,
/// the `image` crate's decoder reads it (as `heimdall-imaging` checks).
fn jpeg_has_end_marker(raw: &[u8]) -> bool {
    let mut i = 2;
    while i + 4 <= raw.len() {
        if raw[i] != 0xFF {
            return false;
        }
        let marker = raw[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xDA {
            return raw[i..].windows(2).any(|w| w == [0xFF, 0xD9]);
        }
        i += 2 + usize::from(u16::from_be_bytes([raw[i + 2], raw[i + 3]]));
    }
    false
}

/// The size `PngImagePlugin` opens a PNG with, or None where `Image.open` fails. Pillow reads
/// chunks up to the first IDAT or IEND (the `image` crate wants pixel data before it gives the
/// size): each chunk type must be four word characters and each chunk before it must have its
/// checksum; IHDR gives the size and must name a mode Pillow has.
fn pillow_png_size(raw: &[u8]) -> Option<(u32, u32)> {
    const MODES: [(u8, u8); 15] = [
        (1, 0),
        (2, 0),
        (4, 0),
        (8, 0),
        (16, 0),
        (8, 2),
        (16, 2),
        (1, 3),
        (2, 3),
        (4, 3),
        (8, 3),
        (8, 4),
        (16, 4),
        (8, 6),
        (16, 6),
    ];
    let mut size = None;
    let mut i = 8;
    loop {
        let head = raw.get(i..i + 8)?;
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = &head[4..8];
        if !kind.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_') {
            return None; // "broken PNG file (chunk …)"
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return size;
        }
        let data = raw.get(i + 8..i + 8 + length)?;
        if kind == b"IHDR" {
            let ihdr = data.get(..13)?;
            let (w, h) = (
                u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]),
                u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]),
            );
            if !MODES.contains(&(ihdr[8], ihdr[9])) {
                return None; // "unknown PNG mode"
            }
            size = Some((w, h));
        }
        let crc = raw.get(i + 8 + length..i + 12 + length)?;
        let kind4 = [kind[0], kind[1], kind[2], kind[3]];
        if zlib_rs::crc32::crc32(zlib_rs::crc32::crc32(0, &kind4), data).to_be_bytes() != crc {
            return None; // "broken PNG file (bad header checksum in …)"
        }
        i += 12 + length;
    }
}

fn high(v: u16) -> u8 {
    v.to_be_bytes()[0]
}

/// `img.convert("RGB")` of the image as Pillow opens the file: alpha dropped (no compositing), grey
/// copied to the three bands, 16-bit RGB(A) and grey with alpha (which Pillow opens as RGBA) as
/// their high byte, 16-bit grey (Pillow's `I;16`) clipped at 255.
fn pillow_rgb(image: &DynamicImage) -> Vec<u8> {
    match image {
        DynamicImage::ImageLuma8(img) => img.as_raw().iter().flat_map(|&v| [v, v, v]).collect(),
        DynamicImage::ImageLumaA8(img) => {
            img.as_raw().chunks_exact(2).flat_map(|p| [p[0], p[0], p[0]]).collect()
        }
        DynamicImage::ImageRgb8(img) => img.as_raw().clone(),
        DynamicImage::ImageRgba8(img) => {
            img.as_raw().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect()
        }
        DynamicImage::ImageLuma16(img) => img
            .as_raw()
            .iter()
            .flat_map(|&v| {
                let v = u8::try_from(v).unwrap_or(255);
                [v, v, v]
            })
            .collect(),
        DynamicImage::ImageLumaA16(img) => img
            .as_raw()
            .chunks_exact(2)
            .flat_map(|p| {
                let v = high(p[0]);
                [v, v, v]
            })
            .collect(),
        DynamicImage::ImageRgb16(img) => img.as_raw().iter().map(|&v| high(v)).collect(),
        DynamicImage::ImageRgba16(img) => {
            img.as_raw().chunks_exact(4).flat_map(|p| [high(p[0]), high(p[1]), high(p[2])]).collect()
        }
        other => other.to_rgb8().into_raw(),
    }
}

/// One tile as the reference reads it: `Ok(None)` where Pillow can't open or decode it (the tile
/// stays grey), `Err` for one over 4096×4096, else its RGB pixels at 256×256 (Lanczos when the
/// tile has another size).
pub fn tile_pixels(data: &[u8]) -> Result<Option<Vec<u8>>, TileTooLarge> {
    let Ok(reader) = ImageReader::new(Cursor::new(data)).with_guessed_format() else {
        return Ok(None);
    };
    let Some(format) = reader.format() else {
        return Ok(None); // Pillow: "cannot identify image file"
    };
    let size = if format == ImageFormat::Png { pillow_png_size(data) } else { reader.into_dimensions().ok() };
    let Some((w, h)) = size else {
        return Ok(None);
    };
    let pixels = u64::from(w) * u64::from(h);
    if pixels > 2 * PILLOW_MAX_IMAGE_PIXELS {
        return Ok(None); // Pillow's DecompressionBombError, which the reference catches
    }
    if pixels > MAX_TILE_PIXELS {
        return Err(TileTooLarge);
    }
    if format == ImageFormat::Jpeg && !jpeg_has_end_marker(data) {
        return Ok(None);
    }
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    reader.no_limits();
    let Ok(image) = reader.decode() else {
        return Ok(None); // Pillow's OSError ("image file is truncated", "broken data stream", …)
    };
    let rgb = pillow_rgb(&image);
    let (w, h) = (w as usize, h as usize);
    if (w, h) == (TILE_PX, TILE_PX) {
        return Ok(Some(rgb));
    }
    Ok(Some(lanczos_u8(&rgb, w, h, 3, TILE_PX, TILE_PX)))
}

/// A tile's cell (column, row) in the mosaic and its bytes, None for a missing one.
pub type Placed<'a> = ((usize, usize), Option<&'a [u8]>);

/// Lays the tiles (`(col, row)` → its bytes, None for a missing one) on a `span`×`span` grid and
/// returns the PNG.
pub fn stitch(tiles: &[Placed<'_>], span: usize) -> Result<Vec<u8>, TileTooLarge> {
    let side = span * TILE_PX;
    let mut canvas: Vec<u8> = MISSING_GREY.iter().copied().cycle().take(side * side * 3).collect();
    for &((col, row), data) in tiles {
        let Some(data) = data else { continue };
        let Some(part) = tile_pixels(data)? else { continue };
        for y in 0..TILE_PX {
            let at = ((row * TILE_PX + y) * side + col * TILE_PX) * 3;
            canvas[at..at + TILE_PX * 3].copy_from_slice(&part[y * TILE_PX * 3..(y + 1) * TILE_PX * 3]);
        }
    }
    #[allow(clippy::cast_possible_truncation)] // at most 9 tiles of 256 pixels a side
    let side32 = side as u32;
    Ok(write_rgb(&canvas, side32, side32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_bytes_stay_grey() {
        assert_eq!(tile_pixels(b"<html>404</html>"), Ok(None));
        assert_eq!(tile_pixels(b""), Ok(None));
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(data.len()).unwrap_or(0).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend(zlib_rs::crc32::crc32(zlib_rs::crc32::crc32(0, kind), data).to_be_bytes());
        out
    }

    fn header(w: u32, h: u32) -> Vec<u8> {
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend(chunk(b"IHDR", &ihdr));
        out
    }

    /// What Pillow 12.3 opens: a header followed by another chunk, not a header alone or one whose
    /// checksum is wrong.
    #[test]
    fn a_tile_header_over_4096_squared_is_too_large_where_pillow_opens_it() {
        let mut opened = header(5000, 4000);
        opened.extend(chunk(b"IEND", b""));
        assert_eq!(tile_pixels(&opened), Err(TileTooLarge));
        assert_eq!(tile_pixels(&header(5000, 4000)), Ok(None));
        let mut bad = header(5000, 4000);
        let at = bad.len() - 4;
        bad[at..].copy_from_slice(&[0; 4]);
        bad.extend(chunk(b"IDAT", b"x"));
        assert_eq!(tile_pixels(&bad), Ok(None));
    }

    #[test]
    fn a_jpeg_without_its_end_is_unreadable() {
        assert!(!jpeg_has_end_marker(b"\xFF\xD8\xFF\xDA\x00\x02\x01\x02"));
        assert!(jpeg_has_end_marker(b"\xFF\xD8\xFF\xDA\x00\x02\x01\x02\xFF\xD9"));
    }
}
