//! Images for vision prompts (AI-008, ADR-0030): re-encoded from pixels, so no metadata leaves. Port
//! of `heimdall.ai.images`.
//!
//! A picture sent to a model is decoded, turned upright by its EXIF orientation, downscaled to the
//! model's limit and encoded again as a fresh JPEG (or PNG when it has transparency) with nothing but
//! pixels in it: no EXIF (GPS, device, times), XMP, IPTC, ICC profile, comments or embedded thumbnail.
//! The evidence item itself is never touched. Only [`prepare_image`] builds an [`ImagePart`], and
//! providers check each part again with [`assert_metadata_free`] before sending it.

use std::io::Cursor;

use heimdall_core::AdapterError;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageEncoder};

use crate::decode::{self, PILLOW_MAX_IMAGE_PIXELS};
use crate::pytext::{py_isspace, py_repr};
use crate::resample::{lanczos_u8_box, reduce};

/// The hosted model resizes anything larger than about this on its long edge, so sending more only
/// costs upload time; local vision models take less, and the provider's setting wins.
pub const DEFAULT_MAX_EDGE: u32 = 1568;
/// Refuse decompression bombs before decoding.
pub const MAX_SOURCE_PIXELS: u64 = 100_000_000;
pub const JPEG_QUALITY: u8 = 90;
const LABEL_MAX: usize = 200;

/// What a prepared image is encoded as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Jpeg,
    Png,
}

impl MediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaType::Jpeg => "image/jpeg",
            MediaType::Png => "image/png",
        }
    }
}

/// One picture in a prompt. `label` is how the prompt refers to it ("subject", "crop C3"). The
/// fields are private: only [`prepare_image`] builds one, after stripping the metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagePart {
    label: String,
    media_type: MediaType,
    data: Vec<u8>,
    width: u32,
    height: u32,
}

impl ImagePart {
    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn media_type(&self) -> MediaType {
        self.media_type
    }
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
}

/// Python's `" ".join(label.split())[:200]`.
fn normalise_label(label: &str) -> String {
    let joined = label.split(py_isspace).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    joined.chars().take(LABEL_MAX).collect()
}

/// The size Pillow's `thumbnail((max_edge, max_edge))` gives: the aspect kept, each side rounded to
/// whichever of floor and ceiling keeps it closer (floor on a tie), at least 1. `None` when the image
/// already fits.
pub fn thumbnail_size(width: u32, height: u32, max_edge: u32) -> Option<(u32, u32)> {
    let (x, y) = (f64::from(max_edge), f64::from(max_edge));
    if max_edge >= width && max_edge >= height {
        return None;
    }
    let aspect = f64::from(width) / f64::from(height);
    let round_aspect = |number: f64, key: &dyn Fn(f64) -> f64| -> u32 {
        let (lo, hi) = (number.floor(), number.ceil());
        let best = if key(hi) < key(lo) { hi } else { lo };
        (best as u32).max(1)
    };
    if x / y >= aspect {
        let w = round_aspect(y * aspect, &|n| (aspect - n / y).abs());
        Some((w, max_edge))
    } else {
        let h = round_aspect(x / aspect, &|n| if n == 0.0 { 0.0 } else { (aspect - x / n).abs() });
        Some((max_edge, h))
    }
}

/// Pillow resizes RGBA premultiplied ("RGBa"); these are its integer conversions.
fn premultiply(pixels: &mut [u8]) {
    for p in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(p[3]);
        for c in &mut p[..3] {
            let tmp = u32::from(*c) * alpha + 128;
            *c = (((tmp >> 8) + tmp) >> 8) as u8;
        }
    }
}

fn unpremultiply(pixels: &mut [u8]) {
    for p in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(p[3]);
        if alpha != 0 && alpha != 255 {
            for c in &mut p[..3] {
                *c = (255 * u32::from(*c) / alpha).min(255) as u8;
            }
        }
    }
}

/// Pillow's `thumbnail` runs `resize(..., reducing_gap=2.0)`: a shrink by more than twice the gap
/// on an axis is first box-reduced by a whole factor, and Lanczos then reads the matching box. An RGBA
/// picture is resized premultiplied through a call that drops `reducing_gap`, so it is never reduced.
const REDUCING_GAP: f64 = 2.0;

/// `pixels.thumbnail((max_edge, max_edge), LANCZOS)` on interleaved RGB or RGBA.
fn thumbnail(pixels: Vec<u8>, width: u32, height: u32, bands: usize, max_edge: u32) -> (Vec<u8>, u32, u32) {
    let Some((tw, th)) = thumbnail_size(width, height, max_edge) else {
        return (pixels, width, height);
    };
    let (w, h, tw_, th_) = (width as usize, height as usize, tw as usize, th as usize);
    let alpha = bands == 4;
    let mut pixels = pixels;
    if alpha {
        premultiply(&mut pixels);
    }
    let factor = |size: usize, target: usize| ((size as f64 / target as f64 / REDUCING_GAP) as usize).max(1);
    let (fx, fy) = (factor(w, tw_), factor(h, th_));
    let (mut src, mut sw, mut sh) = (pixels, w, h);
    let mut region = [0.0, 0.0, w as f64, h as f64];
    if !alpha && (fx > 1 || fy > 1) {
        // With the whole image as the box, Pillow's "safe box" is the whole image too.
        (src, sw, sh) = reduce(&src, w, h, bands, fx, fy);
        region = [0.0, 0.0, w as f64 / fx as f64, h as f64 / fy as f64];
    }
    let mut out = lanczos_u8_box(&src, sw, sh, bands, tw_, th_, region);
    if alpha {
        unpremultiply(&mut out);
    }
    (out, tw, th)
}

/// The decoded, upright, downscaled picture before it is encoded.
struct Pixels {
    data: Vec<u8>,
    width: u32,
    height: u32,
    alpha: bool,
}

fn pixels_for_prompt(raw: &[u8], label: &str, max_edge: u32) -> Result<Pixels, AdapterError> {
    let undecodable =
        || AdapterError::invalid_input(format!("image {} could not be decoded", py_repr(label)));
    // Python turns Pillow's decompression-bomb warning into an error, so anything over Pillow's
    // limit is "could not be decoded" before the size check below is reached.
    let decoded = decode::decode(raw, PILLOW_MAX_IMAGE_PIXELS).map_err(|_| undecodable())?;
    let (w, h) = (decoded.image.width(), decoded.image.height());
    if u64::from(w) * u64::from(h) > MAX_SOURCE_PIXELS {
        return Err(AdapterError::invalid_input(format!(
            "image {} is too large to send ({w}x{h})",
            py_repr(label)
        )));
    }
    let alpha = decode::pillow_has_alpha(raw, &decoded);
    let mut upright: DynamicImage = decoded.image;
    upright.apply_orientation(decoded.orientation);
    let (width, height) = (upright.width(), upright.height());
    let pixels = decode::rgb_or_rgba(&upright, alpha);
    drop(upright);
    let (data, width, height) = thumbnail(pixels, width, height, if alpha { 4 } else { 3 }, max_edge);
    Ok(Pixels { data, width, height, alpha })
}

/// The interleaved RGB or RGBA picture [`prepare_image`] encodes, its size and whether it has
/// alpha. For the parity tests: the encoded bytes depend on the encoder, these must not.
#[doc(hidden)]
pub fn pixels_before_encoding(raw: &[u8], max_edge: u32) -> Result<(Vec<u8>, u32, u32, bool), AdapterError> {
    let p = pixels_for_prompt(raw, "image", max_edge)?;
    Ok((p.data, p.width, p.height, p.alpha))
}

/// Decode `raw`, apply its orientation, fit it inside `max_edge` and re-encode it bare.
pub fn prepare_image(raw: &[u8], label: &str, max_edge: u32) -> Result<ImagePart, AdapterError> {
    let label = normalise_label(label);
    if label.is_empty() {
        return Err(AdapterError::invalid_input("an image in a prompt needs a label"));
    }
    if max_edge < 64 {
        return Err(AdapterError::invalid_input("max_edge is too small to be useful"));
    }
    let Pixels { data: pixels, width, height, alpha } = pixels_for_prompt(raw, &label, max_edge)?;

    // A new image from the raw pixel buffer carries no metadata at all (no exif, icc, comments).
    let mut out = Cursor::new(Vec::new());
    let encode_error =
        |err: image::ImageError| AdapterError::invalid_input(format!("image could not be encoded: {err}"));
    let media_type = if alpha {
        PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive)
            .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
            .map_err(encode_error)?;
        MediaType::Png
    } else {
        JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .write_image(&pixels, width, height, ExtendedColorType::Rgb8)
            .map_err(encode_error)?;
        MediaType::Jpeg
    };
    let data = out.into_inner();
    assert_metadata_free(&data)?;
    Ok(ImagePart { label, media_type, data, width, height })
}

/// Raise unless `data` is a JPEG or PNG with no metadata segments or chunks.
pub fn assert_metadata_free(data: &[u8]) -> Result<(), AdapterError> {
    if data.starts_with(b"\xff\xd8\xff") {
        check_jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        check_png(data)
    } else {
        Err(AdapterError::invalid_input("only re-encoded JPEG or PNG images may be sent to a model"))
    }
}

/// JPEG markers that may appear: SOF0-15 (except DHT/JPG/DAC, which sit in that range), DHT, DQT,
/// DRI, SOS. APP0 is the bare JFIF header. APP1-15 (EXIF, XMP, ICC, IPTC, ...) and COM are not.
fn jpeg_marker_allowed(marker: u8) -> bool {
    matches!(marker, 0xC4 | 0xDB | 0xDD | 0xDA | 0xE0)
        || ((0xC0..0xD0).contains(&marker) && marker != 0xC8 && marker != 0xCC)
}

/// Python's slice `data[a:b]`, which clamps instead of failing.
fn slice(data: &[u8], a: usize, b: usize) -> &[u8] {
    let end = b.min(data.len());
    &data[a.min(end)..end]
}

fn check_jpeg(data: &[u8]) -> Result<(), AdapterError> {
    let mut i = 2;
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            return Err(AdapterError::invalid_input("malformed JPEG"));
        }
        let marker = data[i + 1];
        let length = usize::from(u16::from_be_bytes([data[i + 2], data[i + 3]]));
        if !jpeg_marker_allowed(marker) {
            return Err(AdapterError::invalid_input(format!(
                "JPEG carries a metadata segment (0xFF{marker:02X})"
            )));
        }
        if marker == 0xE0 && slice(data, i + 4, i + 9) != b"JFIF\x00" {
            return Err(AdapterError::invalid_input("JPEG carries an APP0 segment other than JFIF"));
        }
        if marker == 0xDA {
            // start of scan: entropy-coded data follows to the end
            return Ok(());
        }
        i += 2 + length;
    }
    Err(AdapterError::invalid_input("malformed JPEG"))
}

const PNG_ALLOWED: [&[u8]; 5] = [b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND"];

fn check_png(data: &[u8]) -> Result<(), AdapterError> {
    let mut i = 8;
    while i + 8 <= data.len() {
        let length = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        let kind = &data[i + 4..i + 8];
        if !PNG_ALLOWED.contains(&kind) {
            let latin1: String = kind.iter().map(|&b| char::from(b)).collect();
            return Err(AdapterError::invalid_input(format!("PNG carries a {} chunk", py_repr(&latin1))));
        }
        if kind == b"IEND" {
            return Ok(());
        }
        i += 12 + length;
    }
    Err(AdapterError::invalid_input("malformed PNG"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_squeezed_and_capped() {
        assert_eq!(normalise_label("  crop \n C3 "), "crop C3");
        assert_eq!(normalise_label("a\u{1c}b"), "a b");
        assert_eq!(normalise_label(&"é".repeat(300)).chars().count(), 200);
    }

    #[test]
    fn thumbnail_keeps_the_aspect() {
        assert_eq!(thumbnail_size(3000, 1000, 1000), Some((1000, 333)));
        assert_eq!(thumbnail_size(1000, 3000, 1000), Some((333, 1000)));
        assert_eq!(thumbnail_size(1000, 1000, 1000), None);
        assert_eq!(thumbnail_size(1, 99_999, 64), Some((1, 64)));
    }

    #[test]
    fn premultiply_round_trips_opaque_and_clears_transparent() {
        let mut px = vec![10, 20, 30, 255, 200, 100, 50, 0, 200, 100, 50, 128];
        premultiply(&mut px);
        assert_eq!(&px[..8], &[10, 20, 30, 255, 0, 0, 0, 0]);
        unpremultiply(&mut px);
        assert_eq!(&px[..4], &[10, 20, 30, 255]);
        assert!(px[8].abs_diff(200) <= 2 && px[9].abs_diff(100) <= 2);
    }

    #[test]
    fn jpeg_and_png_checks_follow_python_slicing() {
        assert!(assert_metadata_free(b"\xff\xd8\xff").is_err());
        assert!(assert_metadata_free(b"\x89PNG\r\n\x1a\n").is_err());
        assert!(assert_metadata_free(b"GIF89a....").is_err());
    }
}
