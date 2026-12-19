//! `crop_png`: the box cut out of the image, written as PNG the way Pillow writes it.
//!
//! Pillow's PNG writer stores the crop's mode, a tRNS chunk for a single transparent colour and an
//! iCCP chunk (named "ICC Profile") for the source's ICC profile, and nothing else of the source.
//! The pixel data is compressed by the `png` crate, so the file's bytes (and its SHA-256) differ
//! from Pillow's; the chunks and the decoded pixels are the same.

use crate::pillow::{self, Mode, OpenError, Picture};

/// A box in the pixels of the image as shown (after its orientation is applied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropBox {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// Why `crop_png` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CropError {
    /// The reference's `InvalidInput`, with its message.
    Invalid(String),
    /// An exception the reference doesn't catch (the run crashes): `"<Type>: <message>"`.
    Unexpected(String),
}

/// The box cut out of the image, as PNG. `min_side` and `max_pixels` are the adapter's config.
pub fn crop_png(raw: &[u8], cut: &CropBox, min_side: i128, max_pixels: i128) -> Result<Vec<u8>, CropError> {
    let picture = pillow::open(raw, max_pixels).map_err(|err| match err {
        OpenError::Unreadable(msg) => CropError::Invalid(format!("can't read the image: {msg}")),
        OpenError::TooBig { width, height } => {
            CropError::Invalid(format!("the image is {width}x{height}, too big to crop"))
        }
        OpenError::Unexpected(msg) => CropError::Unexpected(msg),
    })?;
    let part = crop(picture, cut, min_side)?;
    if let Some(message) = part.save_fails {
        return Err(CropError::Unexpected(message));
    }
    encode(&part).map_err(|err| CropError::Unexpected(format!("OSError: {err}")))
}

/// The checks of `crop_png` after decoding, and the cut.
pub fn crop(picture: Picture, cut: &CropBox, min_side: i128) -> Result<Picture, CropError> {
    let (w, h) = (i128::from(picture.width), i128::from(picture.height));
    let (x, y, bw, bh) =
        (i128::from(cut.x), i128::from(cut.y), i128::from(cut.width), i128::from(cut.height));
    if x + bw > w || y + bh > h {
        return Err(CropError::Invalid(format!(
            "the box {bw}x{bh} at ({x}, {y}) doesn't fit the {w}x{h} image"
        )));
    }
    if bw.min(bh) < min_side {
        return Err(CropError::Invalid(format!("the crop is smaller than {min_side} px on a side")));
    }
    // The box fits, so every value is within the image's u32 size.
    let n = picture.mode.bands();
    let (x, y, bw, bh, w) = (x as usize, y as usize, bw as usize, bh as usize, w as usize);
    let mut data = Vec::with_capacity(bw * bh * n);
    for row in y..y + bh {
        let start = (row * w + x) * n;
        data.extend_from_slice(&picture.data[start..start + bw * n]);
    }
    Ok(Picture { width: bw as u32, height: bh as u32, data, ..picture })
}

/// The crop as a PNG file: IHDR, iCCP, tRNS, IDAT, IEND.
pub fn encode(part: &Picture) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, part.width, part.height);
        encoder.set_color(match part.mode {
            Mode::L => png::ColorType::Grayscale,
            Mode::La => png::ColorType::GrayscaleAlpha,
            Mode::Rgb => png::ColorType::Rgb,
            Mode::Rgba => png::ColorType::Rgba,
        });
        encoder.set_depth(png::BitDepth::Eight);
        if let Some(trns) = &part.trns {
            encoder.set_trns(trns.clone());
        }
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&part.data)?;
        writer.finish()?;
    }
    if let Some(icc) = &part.icc {
        // Right after IHDR (8-byte signature, 25-byte chunk), as Pillow places it.
        let mut data = b"ICC Profile\0\0".to_vec();
        data.extend(zlib_stored(icc));
        let chunk = chunk(b"iCCP", &data);
        out.splice(33..33, chunk);
    }
    Ok(out)
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut crc_input = kind.to_vec();
    crc_input.extend_from_slice(data);
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend((data.len() as u32).to_be_bytes());
    out.extend_from_slice(&crc_input);
    out.extend(crc32(&crc_input).to_be_bytes());
    out
}

/// A zlib stream of stored (uncompressed) deflate blocks: any reader inflates it.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = data.chunks(0xFFFF).peekable();
    if blocks.peek().is_none() {
        out.extend([1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(block) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    out.extend(adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_zlibs() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
