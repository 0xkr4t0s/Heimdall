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

use crate::decode::{self, DecodeError, Decoded, PILLOW_MAX_IMAGE_PIXELS};
use crate::phash::PHASH_MAX_PIXELS;
use crate::pytext::{py_isspace, py_repr};
use crate::resample::{lanczos_u8_box, reduce};

/// The long edge a picture is fitted to when the model's own limits aren't known (local models).
pub const DEFAULT_MAX_EDGE: u32 = 1568;
/// Refuse decompression bombs before decoding.
pub const MAX_SOURCE_PIXELS: u64 = 100_000_000;
pub const JPEG_QUALITY: u8 = 90;
const LABEL_MAX: usize = 200;

/// The side of the square of pixels Claude counts as one visual token.
const CLAUDE_PATCH: u32 = 28;
/// The Claude API refuses a picture whose base64 text is over 10 MB: this many bytes before encoding.
const CLAUDE_MAX_BYTES: usize = 7_500_000;

/// The largest picture a model takes as it is. The Claude API downscales a larger one before the model
/// sees it, so the pixels the model answers in would no longer be those of the picture that was sent;
/// a picture fitted to these limits first is seen exactly as sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageLimits {
    /// Pixels on the long edge.
    pub max_edge: u32,
    /// Visual tokens, one for each started 28 x 28 pixel square. For most photos this limit is
    /// reached before the edge is.
    pub max_tokens: Option<u32>,
    /// Bytes of the encoded picture.
    pub max_bytes: Option<usize>,
}

impl ImageLimits {
    /// Claude 4.7 and later.
    pub const CLAUDE_HIGH_RESOLUTION: Self =
        Self { max_edge: 2576, max_tokens: Some(4784), max_bytes: Some(CLAUDE_MAX_BYTES) };
    /// Every other Claude model.
    pub const CLAUDE_STANDARD: Self =
        Self { max_edge: 1568, max_tokens: Some(1568), max_bytes: Some(CLAUDE_MAX_BYTES) };

    /// Only the long edge counts.
    pub const fn edge(max_edge: u32) -> Self {
        Self { max_edge, max_tokens: None, max_bytes: None }
    }

    /// The size a picture is shrunk to, its aspect kept; `None` when it already fits.
    pub fn fit(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        match self.max_tokens {
            None => thumbnail_size(width, height, self.max_edge),
            Some(max_tokens) => claude_size(width, height, self.max_edge, max_tokens),
        }
    }
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self::edge(DEFAULT_MAX_EDGE)
    }
}

/// The size the Claude API resizes a picture to, as its vision guide publishes the rule: the largest
/// that keeps the aspect and stays within both limits, with halves rounded to even.
fn claude_size(width: u32, height: u32, max_edge: u32, max_tokens: u32) -> Option<(u32, u32)> {
    let fits = |w: u32, h: u32| {
        let (across, down) = (w.div_ceil(CLAUDE_PATCH), h.div_ceil(CLAUDE_PATCH));
        across.max(down) <= max_edge / CLAUDE_PATCH
            && u64::from(across) * u64::from(down) <= max_tokens.into()
    };
    if fits(width, height) {
        return None;
    }
    let (long, short) = (width.max(height), width.min(height));
    let aspect = f64::from(long) / f64::from(short);
    let short_for = |long: u32| ((f64::from(long) / aspect).round_ties_even() as u32).max(1);
    // One pixel always fits and the whole length never does.
    let (mut fitting, mut too_long) = (1, long);
    while fitting + 1 < too_long {
        let middle = fitting + (too_long - fitting) / 2;
        if fits(middle, short_for(middle)) {
            fitting = middle;
        } else {
            too_long = middle;
        }
    }
    let short = short_for(fitting);
    Some(if height > width { (short, fitting) } else { (fitting, short) })
}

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
    source_size: (u32, u32),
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
    /// Width and height of the picture it was made from, upright and before any shrinking.
    pub fn source_size(&self) -> (u32, u32) {
        self.source_size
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

/// `pixels.thumbnail(size, LANCZOS)` on interleaved RGB or RGBA, to the size `limits` gives.
fn thumbnail(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    bands: usize,
    limits: ImageLimits,
) -> (Vec<u8>, u32, u32) {
    let Some((tw, th)) = limits.fit(width, height) else {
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
    source_size: (u32, u32),
}

fn pixels_for_prompt(raw: &[u8], label: &str, limits: ImageLimits) -> Result<Pixels, AdapterError> {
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
    Ok(upright_within(raw, decoded, |_, _| limits))
}

/// The decoded picture upright, in RGB or RGBA, and fitted to the limits its upright size gets.
fn upright_within(raw: &[u8], decoded: Decoded, limits: impl Fn(u32, u32) -> ImageLimits) -> Pixels {
    let alpha = decode::pillow_has_alpha(raw, &decoded);
    let mut upright: DynamicImage = decoded.image;
    upright.apply_orientation(decoded.orientation);
    let source_size @ (width, height) = (upright.width(), upright.height());
    let pixels = decode::rgb_or_rgba(&upright, alpha);
    drop(upright);
    let bands = if alpha { 4 } else { 3 };
    let (data, width, height) = thumbnail(pixels, width, height, bands, limits(width, height));
    Pixels { data, width, height, alpha, source_size }
}

/// The interleaved RGB or RGBA picture [`prepare_image`] encodes, its size and whether it has
/// alpha. For the parity tests: the encoded bytes depend on the encoder, these must not.
#[doc(hidden)]
pub fn pixels_before_encoding(raw: &[u8], max_edge: u32) -> Result<(Vec<u8>, u32, u32, bool), AdapterError> {
    let p = pixels_for_prompt(raw, "image", ImageLimits::edge(max_edge))?;
    Ok((p.data, p.width, p.height, p.alpha))
}

/// Decode `raw`, apply its orientation, fit it inside `limits` and re-encode it bare.
pub fn prepare_image(raw: &[u8], label: &str, limits: ImageLimits) -> Result<ImagePart, AdapterError> {
    let label = normalise_label(label);
    if label.is_empty() {
        return Err(AdapterError::invalid_input("an image in a prompt needs a label"));
    }
    if limits.max_edge < 64 {
        return Err(AdapterError::invalid_input("max_edge is too small to be useful"));
    }
    let mut part = encode_within(raw, &label, limits)?;
    // A photo with transparency stays a PNG, which can come out larger than the model takes.
    while limits.max_bytes.is_some_and(|max| part.data.len() > max) {
        part = encode_within(raw, &label, ImageLimits::edge(part.width.max(part.height) / 5 * 4))?;
    }
    Ok(part)
}

fn encode_within(raw: &[u8], label: &str, limits: ImageLimits) -> Result<ImagePart, AdapterError> {
    let pixels = pixels_for_prompt(raw, label, limits)?;
    let (width, height, source_size) = (pixels.width, pixels.height, pixels.source_size);
    let (media_type, data) = encode(&pixels)
        .map_err(|err| AdapterError::invalid_input(format!("image could not be encoded: {err}")))?;
    assert_metadata_free(&data)?;
    Ok(ImagePart { label: label.to_owned(), media_type, data, width, height, source_size })
}

/// A new image from the raw pixel buffer: it carries no metadata at all (no exif, icc, comments).
fn encode(pixels: &Pixels) -> Result<(MediaType, Vec<u8>), image::ImageError> {
    let Pixels { data, width, height, alpha, .. } = pixels;
    let mut out = Cursor::new(Vec::new());
    let media_type = if *alpha {
        PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive).write_image(
            data,
            *width,
            *height,
            ExtendedColorType::Rgba8,
        )?;
        MediaType::Png
    } else {
        JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).write_image(
            data,
            *width,
            *height,
            ExtendedColorType::Rgb8,
        )?;
        MediaType::Jpeg
    };
    Ok((media_type, out.into_inner()))
}

/// A picture made small for a screen: upright, bare of metadata, never enlarged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmallPicture {
    pub media_type: MediaType,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// How many times longer than [`small_picture`]'s edge a long, narrow picture may stay.
const SMALL_LONGEST: u32 = 10;

/// `raw` with its long edge at `edge` pixels. A long, narrow picture (the screenshot of a whole page)
/// keeps half of that on its short edge instead, up to ten times `edge` on the long one, so that a
/// screen can show a readable part of it. It decodes what [`crate::phash`] decodes, so a picture
/// that got a pHash when it was captured can be made small.
pub fn small_picture(raw: &[u8], edge: u32) -> Result<SmallPicture, DecodeError> {
    let decoded = decode::decode(raw, PHASH_MAX_PIXELS)?;
    let pixels = upright_within(raw, decoded, |w, h| {
        let (long, short) = (u64::from(w.max(h)), u64::from(w.min(h).max(1)));
        let wanted = u32::try_from(long * u64::from(edge / 2) / short).unwrap_or(u32::MAX);
        ImageLimits::edge(wanted.clamp(edge, edge.saturating_mul(SMALL_LONGEST)))
    });
    let (media_type, data) = encode(&pixels)?;
    Ok(SmallPicture { media_type, data, width: pixels.width, height: pixels.height })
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
    fn ai008_claude_limits_give_the_sizes_the_api_resizes_to() {
        let (high, standard) = (ImageLimits::CLAUDE_HIGH_RESOLUTION, ImageLimits::CLAUDE_STANDARD);
        // The examples of the API's vision guides, as their published function gives them.
        assert_eq!(high.fit(3840, 2160), Some((2576, 1449)));
        assert_eq!(high.fit(1920, 1080), None);
        assert_eq!(high.fit(2000, 1500), None);
        assert_eq!(standard.fit(1920, 1080), Some((1456, 819)));
        assert_eq!(standard.fit(2000, 1500), Some((1270, 952)));
        assert_eq!(standard.fit(1075, 1520), Some((924, 1307)));
        assert_eq!(standard.fit(1092, 1092), None);
        // A phone photo reaches the token limit before the edge, either way up.
        let (w, h) = high.fit(4032, 3024).unwrap();
        assert!(w < 2576 && w.div_ceil(28) * h.div_ceil(28) <= 4784, "{w} x {h}");
        assert_eq!(high.fit(3024, 4032), Some((h, w)));
        assert_eq!(high.fit(w, h), None);
        assert_eq!(high.fit(1, 99_999), Some((1, 2576)));
        assert_eq!(ImageLimits::edge(1568).fit(3136, 2000), Some((1568, 1000)));
    }

    #[test]
    fn ai008_a_picture_too_large_to_send_is_shrunk_until_it_fits() {
        // Noise with transparency: a PNG that hardly compresses.
        let mut state = 1u32;
        let noise = image::RgbaImage::from_fn(400, 300, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgba(state.to_be_bytes())
        });
        let mut raw = Cursor::new(Vec::new());
        noise.write_to(&mut raw, image::ImageFormat::Png).unwrap();
        let limits = ImageLimits { max_bytes: Some(200_000), ..ImageLimits::CLAUDE_HIGH_RESOLUTION };
        let part = prepare_image(raw.get_ref(), "subject", limits).unwrap();
        assert_eq!(part.media_type(), MediaType::Png);
        assert!(part.data().len() <= 200_000 && part.width() < 400, "{} bytes", part.data().len());
        assert_eq!(part.source_size(), (400, 300));
    }

    fn png_of(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let blank = vec![200; (width * height * 3) as usize];
        PngEncoder::new(&mut out).write_image(&blank, width, height, ExtendedColorType::Rgb8).unwrap();
        out.into_inner()
    }

    #[test]
    fn ui010_small_pictures_fit_and_long_ones_stay_readable() {
        for ((w, h), size) in [
            ((100, 50), (100, 50)),      // never enlarged
            ((960, 720), (480, 360)),    // the long edge
            ((640, 6400), (240, 2400)),  // a page's screenshot: half the edge across
            ((200, 3000), (200, 3000)),  // narrower than that: as it is
            ((300, 15_000), (96, 4800)), // and no longer than ten edges
        ] {
            let small = small_picture(&png_of(w, h), 480).unwrap();
            assert_eq!((small.width, small.height), size, "{w}x{h}");
            assert_eq!(small.media_type, MediaType::Jpeg);
            assert!(assert_metadata_free(&small.data).is_ok());
        }
        assert!(small_picture(b"<svg/>", 480).is_err());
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
