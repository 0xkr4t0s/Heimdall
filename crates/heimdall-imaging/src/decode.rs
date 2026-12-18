//! Decoding as the Python reference sees an image through Pillow: the first frame, the size checked
//! against Pillow's decompression-bomb limits before any pixel is decoded, and the colour modes
//! mapped the way Pillow's `convert` maps them.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, metadata::Orientation};

/// Pillow's `Image.MAX_IMAGE_PIXELS`: above it Pillow warns, above twice it refuses to open.
pub const PILLOW_MAX_IMAGE_PIXELS: u64 = 1024 * 1024 * 1024 / 4 / 3;

/// Why an image could not be read.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    /// Not a format this crate reads (SVG, text, an unknown container).
    #[error("not an image format that can be decoded")]
    UnknownFormat,
    /// More pixels than the limit, checked before decoding.
    #[error("image of {width}x{height} pixels is over the decoding limit")]
    TooLarge { width: u32, height: u32 },
    /// Truncated or corrupt data, or a variant of the format the decoder doesn't support.
    #[error("image could not be decoded: {0}")]
    Corrupt(String),
}

impl From<image::ImageError> for DecodeError {
    fn from(err: image::ImageError) -> Self {
        DecodeError::Corrupt(err.to_string())
    }
}

/// A decoded first frame with what the Python reference would know about it.
pub(crate) struct Decoded {
    pub image: DynamicImage,
    pub format: ImageFormat,
    pub orientation: Orientation,
}

/// Decode `raw`, refusing more than `max_pixels` pixels before decoding.
pub(crate) fn decode(raw: &[u8], max_pixels: u64) -> Result<Decoded, DecodeError> {
    let mut reader = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|err| DecodeError::Corrupt(err.to_string()))?;
    let format = reader.format().ok_or(DecodeError::UnknownFormat)?;
    if format == ImageFormat::Jpeg && !jpeg_has_end_marker(raw) {
        // libjpeg needs the end-of-image marker, and Pillow refuses the file without it.
        return Err(DecodeError::Corrupt("image file is truncated".to_owned()));
    }
    // The pixel count below is the limit; the decoder's own allocation cap would refuse images that
    // Pillow opens.
    reader.limits(Limits::no_limits());
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > max_pixels {
        return Err(DecodeError::TooLarge { width, height });
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let image = DynamicImage::from_decoder(decoder)?;
    Ok(Decoded { image, format, orientation })
}

/// Whether an end-of-image marker follows the first scan. Segments before the scan are skipped by
/// their length, so a thumbnail inside EXIF doesn't count; inside entropy-coded data a 0xFF byte is
/// always followed by 0x00 or a restart or scan marker, so 0xFF 0xD9 there is the real end.
fn jpeg_has_end_marker(raw: &[u8]) -> bool {
    let mut i = 2;
    while i + 4 <= raw.len() {
        if raw[i] != 0xFF {
            return false;
        }
        let marker = raw[i + 1];
        if marker == 0xFF {
            i += 1; // fill byte
            continue;
        }
        if marker == 0xDA {
            return raw[i..].windows(2).any(|w| w == [0xFF, 0xD9]);
        }
        i += 2 + usize::from(u16::from_be_bytes([raw[i + 2], raw[i + 3]]));
    }
    false
}

/// ITU-R 601-2 luma in Pillow's fixed point (`L24` in `Convert.c`).
pub(crate) fn l24(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 19595 + u32::from(g) * 38470 + u32::from(b) * 7471 + 0x8000) >> 16) as u8
}

/// 16-bit samples as Pillow loads them into 8-bit modes: the high byte ("RGB;16B", "LA;16B").
fn high(v: u16) -> u8 {
    (v >> 8) as u8
}

/// Pillow opens 16-bit grey as "I;16", and converting that to 8 bits clips at 255.
fn clip16(v: u16) -> u8 {
    v.min(255) as u8
}

/// `img.convert("L")` as Pillow does it from the mode it would have opened the file in.
pub(crate) fn grey(image: &DynamicImage) -> Vec<u8> {
    match image {
        DynamicImage::ImageLuma8(buf) => buf.as_raw().clone(),
        DynamicImage::ImageLumaA8(buf) => buf.as_raw().chunks_exact(2).map(|p| p[0]).collect(),
        DynamicImage::ImageRgb8(buf) => buf.as_raw().chunks_exact(3).map(|p| l24(p[0], p[1], p[2])).collect(),
        DynamicImage::ImageRgba8(buf) => {
            buf.as_raw().chunks_exact(4).map(|p| l24(p[0], p[1], p[2])).collect()
        }
        DynamicImage::ImageLuma16(buf) => buf.as_raw().iter().map(|&v| clip16(v)).collect(),
        DynamicImage::ImageLumaA16(buf) => buf.as_raw().chunks_exact(2).map(|p| high(p[0])).collect(),
        DynamicImage::ImageRgb16(buf) => {
            buf.as_raw().chunks_exact(3).map(|p| l24(high(p[0]), high(p[1]), high(p[2]))).collect()
        }
        DynamicImage::ImageRgba16(buf) => {
            buf.as_raw().chunks_exact(4).map(|p| l24(high(p[0]), high(p[1]), high(p[2]))).collect()
        }
        other => other.to_rgb8().as_raw().chunks_exact(3).map(|p| l24(p[0], p[1], p[2])).collect(),
    }
}

/// Interleaved 8-bit RGB (3 bands) or RGBA (4 bands), as Pillow's `convert("RGB")` / `convert("RGBA")`
/// gives them.
pub(crate) fn rgb_or_rgba(image: &DynamicImage, alpha: bool) -> Vec<u8> {
    let bands = if alpha { 4 } else { 3 };
    let push = |out: &mut Vec<u8>, r: u8, g: u8, b: u8, a: u8| {
        out.extend_from_slice(&[r, g, b]);
        if alpha {
            out.push(a);
        }
    };
    let mut out = Vec::with_capacity(image.width() as usize * image.height() as usize * bands);
    match image {
        DynamicImage::ImageLuma8(buf) => buf.as_raw().iter().for_each(|&v| push(&mut out, v, v, v, 255)),
        DynamicImage::ImageLumaA8(buf) => {
            buf.as_raw().chunks_exact(2).for_each(|p| push(&mut out, p[0], p[0], p[0], p[1]))
        }
        DynamicImage::ImageRgb8(buf) => {
            buf.as_raw().chunks_exact(3).for_each(|p| push(&mut out, p[0], p[1], p[2], 255))
        }
        DynamicImage::ImageRgba8(buf) => {
            buf.as_raw().chunks_exact(4).for_each(|p| push(&mut out, p[0], p[1], p[2], p[3]))
        }
        DynamicImage::ImageLuma16(buf) => buf.as_raw().iter().for_each(|&v| {
            let v = clip16(v);
            push(&mut out, v, v, v, 255)
        }),
        DynamicImage::ImageLumaA16(buf) => buf.as_raw().chunks_exact(2).for_each(|p| {
            let v = high(p[0]);
            push(&mut out, v, v, v, high(p[1]))
        }),
        DynamicImage::ImageRgb16(buf) => {
            buf.as_raw().chunks_exact(3).for_each(|p| push(&mut out, high(p[0]), high(p[1]), high(p[2]), 255))
        }
        DynamicImage::ImageRgba16(buf) => buf
            .as_raw()
            .chunks_exact(4)
            .for_each(|p| push(&mut out, high(p[0]), high(p[1]), high(p[2]), high(p[3]))),
        other => {
            other.to_rgba8().as_raw().chunks_exact(4).for_each(|p| push(&mut out, p[0], p[1], p[2], p[3]))
        }
    }
    out
}

/// Whether Pillow would open this file in a mode with transparency: "RGBA", "LA", "PA", or "P" with a
/// `transparency` entry. Decoders here expand palettes, so for PNG and GIF this reads the file itself.
pub(crate) fn pillow_has_alpha(raw: &[u8], decoded: &Decoded) -> bool {
    match decoded.format {
        ImageFormat::Png => png_has_alpha(raw).unwrap_or_else(|| decoded.image.color().has_alpha()),
        ImageFormat::Gif => gif_first_frame_transparent(raw).unwrap_or(false),
        _ => decoded.image.color().has_alpha(),
    }
}

/// PNG: colour types 4 and 6 carry alpha; a palette (3) has it when a `tRNS` chunk is present. Grey
/// and RGB with a `tRNS` colour key open in Pillow as plain "L"/"RGB" with an info entry: no alpha.
fn png_has_alpha(raw: &[u8]) -> Option<bool> {
    let colour_type = *raw.get(25)?;
    match colour_type {
        4 | 6 => Some(true),
        3 => {
            let mut i = 8;
            while i + 8 <= raw.len() {
                let length = u32::from_be_bytes(raw[i..i + 4].try_into().ok()?) as usize;
                match &raw[i + 4..i + 8] {
                    b"tRNS" => return Some(true),
                    b"IDAT" | b"IEND" => return Some(false),
                    _ => {}
                }
                i = i.checked_add(12)?.checked_add(length)?;
            }
            Some(false)
        }
        _ => Some(false),
    }
}

/// GIF: Pillow opens the first frame as "P" with `transparency` when its graphic control extension
/// sets the transparency flag, but as "L" (no alpha) when the palette is the identity grey ramp.
fn gif_first_frame_transparent(raw: &[u8]) -> Option<bool> {
    let flags = *raw.get(10)?;
    let mut i = 13;
    let mut palette: Option<&[u8]> = None;
    if flags & 0x80 != 0 {
        let size = 3 << ((flags & 7) + 1);
        palette = Some(raw.get(i..i + size)?);
        i += size;
    }
    let mut transparent = false;
    loop {
        match *raw.get(i)? {
            0x21 => {
                let label = *raw.get(i + 1)?;
                i += 2;
                if label == 0xF9 && *raw.get(i)? >= 1 {
                    transparent = raw.get(i + 1)? & 1 != 0;
                }
                // sub-blocks until the zero-length terminator
                loop {
                    let n = *raw.get(i)? as usize;
                    i += 1 + n;
                    if n == 0 {
                        break;
                    }
                }
            }
            0x2C => {
                let local = *raw.get(i + 9)?;
                if local & 0x80 != 0 {
                    let size = 3 << ((local & 7) + 1);
                    palette = Some(raw.get(i + 10..i + 10 + size)?);
                }
                break;
            }
            _ => return None,
        }
    }
    // No palette, or the identity grey ramp, and Pillow opens the frame as "L".
    let needed = palette
        .is_some_and(|p| !p.chunks_exact(3).enumerate().all(|(n, c)| c.iter().all(|&v| usize::from(v) == n)));
    Some(transparent && needed)
}
