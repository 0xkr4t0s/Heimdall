//! `_prepare`: the file to give Tesseract and the factor it was enlarged by. The evidence file
//! itself is used when it needs no change; otherwise a PNG copy in scratch (never stored), turned
//! upright by its EXIF orientation, in grey or RGB, enlarged with Pillow's Lanczos filter.
//!
//! As the reference, the evidence file's header is read first (its size and EXIF orientation), and
//! its pixels are only decoded when a copy is needed: a file whose body is damaged but whose header
//! is fine goes to Tesseract as it is.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use heimdall_adapter_sdk::{AdapterError, pystr};
use heimdall_imaging::PILLOW_MAX_IMAGE_PIXELS;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::parse::scale_for;
use crate::resample;

/// Formats Tesseract (Leptonica) reads directly; anything else that can be opened is converted to
/// PNG.
pub const NATIVE: [&str; 6] =
    ["image/jpeg", "image/png", "image/tiff", "image/bmp", "image/gif", "image/webp"];

/// What [`prepare`] gives Tesseract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub path: PathBuf,
    pub scale: i64,
}

/// An EXIF orientation tag as Pillow's `getexif().get(0x0112)` holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExifOrientation {
    /// One whole number (the usual SHORT).
    Value(u32),
    /// Several values or a type Pillow doesn't read as an int: not 1, and no transpose.
    Other,
}

fn unreadable(detail: impl std::fmt::Display) -> AdapterError {
    AdapterError::invalid_input(format!("can't read this image: {detail}"))
}

/// The reference's `_prepare(path, mime, scratch, min_side, max_scale)`.
pub fn prepare(
    path: &Path,
    mime: &str,
    scratch: &Path,
    min_side: i64,
    max_scale: i64,
) -> Result<Prepared, AdapterError> {
    let raw = std::fs::read(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => unreadable(format!(
            "[Errno 2] No such file or directory: {}",
            pystr::repr(&path.to_string_lossy())
        )),
        _ => unreadable(e),
    })?;
    let unidentified =
        || unreadable(format!("cannot identify image file {}", pystr::repr(&path.to_string_lossy())));
    let mut reader =
        ImageReader::new(Cursor::new(&raw[..])).with_guessed_format().map_err(|_| unidentified())?;
    let format = reader.format().ok_or_else(unidentified)?;
    reader.limits(Limits::no_limits());
    // A header the decoder can't read is a file Pillow can't identify either.
    let mut decoder = reader.into_decoder().map_err(|_| unidentified())?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if pixels > 2 * PILLOW_MAX_IMAGE_PIXELS {
        return Err(unreadable(format!(
            "Image size ({pixels} pixels) exceeds limit of {} pixels, could be decompression bomb DOS attack.",
            2 * PILLOW_MAX_IMAGE_PIXELS
        )));
    }
    let orientation = if format == ImageFormat::Tiff {
        // Pillow's TIFF `getexif()` is the file's own first IFD.
        exif_orientation(&raw)
    } else {
        decoder.exif_metadata().ok().flatten().and_then(|exif| exif_orientation(&exif))
    };
    let rotated = orientation.is_some_and(|o| o != ExifOrientation::Value(1));
    let scale = scale_for(i64::from(width), i64::from(height), min_side, max_scale);
    if scale == 1 && NATIVE.contains(&mime) && !rotated {
        return Ok(Prepared { path: path.to_path_buf(), scale: 1 });
    }

    if format == ImageFormat::Jpeg && !jpeg_has_end_marker(&raw) {
        // libjpeg needs the end-of-image marker, and Pillow refuses the file without it.
        return Err(unreadable("image file is truncated"));
    }
    let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    // `ImageOps.exif_transpose`: only the eight defined orientations turn the image.
    if let Some(ExifOrientation::Value(v @ 2..=8)) = orientation
        && let Some(o) = u8::try_from(v).ok().and_then(Orientation::from_exif)
    {
        image.apply_orientation(o);
    }
    let (bands, pixels, w, h) = grey_or_rgb(&image);
    let (pixels, w, h) = if scale > 1 {
        let factor = usize::try_from(scale).unwrap_or(1);
        let (out_w, out_h) = (w * factor, h * factor);
        (resample::resize_lanczos(&pixels, w, h, bands, out_w, out_h), out_w, out_h)
    } else {
        (pixels, w, h)
    };
    let target = scratch.join("ocr_input.png");
    let color = if bands == 1 { image::ExtendedColorType::L8 } else { image::ExtendedColorType::Rgb8 };
    let (w32, h32) = (u32::try_from(w).map_err(unreadable)?, u32::try_from(h).map_err(unreadable)?);
    image::save_buffer_with_format(&target, &pixels, w32, h32, color, ImageFormat::Png)
        .map_err(unreadable)?;
    Ok(Prepared { path: target, scale })
}

/// `convert("RGB")` unless the image is already `L` or `RGB`, in the modes Pillow opens each
/// decoded layout as: grey with alpha keeps its grey (Pillow's `LA` turned RGB is that grey three
/// times; a grey PNG with a transparent colour stays `L`), alpha is dropped, 16-bit grey (`I;16`)
/// is clipped to 255, other 16-bit samples keep their high byte. Returns bands, pixels, width,
/// height.
fn grey_or_rgb(image: &DynamicImage) -> (usize, Vec<u8>, usize, usize) {
    let (w, h) = (image.width() as usize, image.height() as usize);
    match image {
        DynamicImage::ImageLuma8(buf) => (1, buf.as_raw().clone(), w, h),
        DynamicImage::ImageLumaA8(buf) => (1, buf.as_raw().chunks_exact(2).map(|p| p[0]).collect(), w, h),
        DynamicImage::ImageLuma16(buf) => {
            (1, buf.as_raw().iter().map(|v| u8::try_from(*v).unwrap_or(u8::MAX)).collect(), w, h)
        }
        DynamicImage::ImageLumaA16(buf) => {
            (1, buf.as_raw().chunks_exact(2).map(|p| high_byte(p[0])).collect(), w, h)
        }
        DynamicImage::ImageRgb8(buf) => (3, buf.as_raw().clone(), w, h),
        DynamicImage::ImageRgba8(buf) => {
            (3, buf.as_raw().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect(), w, h)
        }
        DynamicImage::ImageRgb16(buf) => (3, buf.as_raw().iter().map(|v| high_byte(*v)).collect(), w, h),
        DynamicImage::ImageRgba16(buf) => (
            3,
            buf.as_raw()
                .chunks_exact(4)
                .flat_map(|p| [high_byte(p[0]), high_byte(p[1]), high_byte(p[2])])
                .collect(),
            w,
            h,
        ),
        other => (3, other.to_rgb8().into_raw(), w, h),
    }
}

fn high_byte(v: u16) -> u8 {
    v.to_be_bytes()[0]
}

/// The orientation tag (0x0112) of an EXIF block's first IFD (with or without the `Exif\0\0` of a
/// JPEG APP1 segment), or of a TIFF file itself. None when the block has no such tag or can't be
/// read.
pub fn exif_orientation(exif: &[u8]) -> Option<ExifOrientation> {
    let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let big = match tiff.get(..4)? {
        [b'I', b'I', 42, 0] => false,
        [b'M', b'M', 0, 42] => true,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(at..at + 2)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(at..at + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(ifd)?);
    for i in 0..count {
        let entry = ifd + 2 + i * 12;
        if u16_at(entry)? != 0x0112 {
            continue;
        }
        let (kind, n) = (u16_at(entry + 2)?, u32_at(entry + 4)?);
        return Some(match (kind, n) {
            (1, 1) => ExifOrientation::Value(u32::from(*tiff.get(entry + 8)?)), // BYTE
            (3, 1) => ExifOrientation::Value(u32::from(u16_at(entry + 8)?)),    // SHORT
            (4, 1) => ExifOrientation::Value(u32_at(entry + 8)?),               // LONG
            _ => ExifOrientation::Other,
        });
    }
    None
}

/// Whether an end-of-image marker follows the first scan (as `heimdall-imaging` checks before
/// decoding). Segments before the scan are skipped by their length, so a thumbnail inside EXIF
/// doesn't count; inside entropy-coded data a 0xFF byte is always followed by 0x00 or a restart or
/// scan marker, so 0xFF 0xD9 there is the real end.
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
