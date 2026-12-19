//! An image opened as the Python reference opens it with Pillow: the first frame, Pillow's
//! decompression-bomb limit, the orientation `ImageOps.exif_transpose` applies, and the mode,
//! transparency and ICC profile Pillow would hold, converted the way `crop_png` converts them.
//!
//! The reference keeps a crop in L, LA, RGB or RGBA and converts any other mode to RGB (RGBA only
//! for a mode with an "A" band, which no format here opens). Pillow's `convert` carries a
//! single transparent colour along, and its PNG writer stores it as a tRNS chunk; Pillow's PNG
//! writer also stores `info["icc_profile"]`. Pixels come from the `image` crate's decoders (the
//! first GIF frame from the `gif` crate, which keeps the palette), mapped onto those modes.

use std::borrow::Cow;
use std::io::Cursor;

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// Pillow's `Image.MAX_IMAGE_PIXELS`; `Image.open` refuses more than twice as many.
pub const PILLOW_MAX_IMAGE_PIXELS: u64 = 1024 * 1024 * 1024 / 4 / 3;

/// The four modes a crop is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    L,
    La,
    Rgb,
    Rgba,
}

impl Mode {
    pub fn bands(self) -> usize {
        match self {
            Mode::L => 1,
            Mode::La => 2,
            Mode::Rgb => 3,
            Mode::Rgba => 4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::L => "L",
            Mode::La => "LA",
            Mode::Rgb => "RGB",
            Mode::Rgba => "RGBA",
        }
    }
}

/// Why an image could not be opened, as the reference reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// Pillow raised an `OSError` (or a `DecompressionBombError`): "can't read the image: …".
    Unreadable(String),
    /// More pixels than the adapter's `max_pixels`, found before decoding.
    TooBig { width: u32, height: u32 },
    /// Pillow would raise something that isn't an `OSError` (the run crashes): `"<Type>: <msg>"`.
    Unexpected(String),
}

/// The first frame, upright, in the mode the crop is written in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub mode: Mode,
    pub width: u32,
    pub height: u32,
    /// Interleaved samples, `mode.bands()` bytes a pixel.
    pub data: Vec<u8>,
    /// The tRNS chunk Pillow writes for the crop (big-endian 16-bit samples), if any.
    pub trns: Option<Vec<u8>>,
    /// `info["icc_profile"]`, which Pillow's PNG writer keeps.
    pub icc: Option<Vec<u8>>,
    /// Pillow's PNG writer would raise this (`"<Type>: <message>"`) when saving the crop.
    pub save_fails: Option<String>,
}

/// The mode Pillow opens a file in, before the crop's conversion. Only what the conversion needs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PillowMode {
    /// "1": converted to RGB.
    Bilevel,
    L,
    La,
    /// "I;16": converted to RGB, clipped at 255.
    I16,
    Rgb,
    Rgba,
    /// "P": converted to RGB through the palette.
    P,
}

/// What `info["transparency"]` holds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Transparency {
    None,
    /// A grey value ("1", "L", "I;16").
    Single(u16),
    /// An RGB colour; for "P", the colour of its transparent entry.
    Rgb(u16, u16, u16),
    /// One alpha a palette entry: Pillow's convert drops it with a warning.
    PerEntry,
}

fn unreadable(err: impl std::fmt::Display) -> OpenError {
    OpenError::Unreadable(err.to_string())
}

/// `Image.open(raw)`, the checks of `crop_png` before decoding, `img.seek(0)` and
/// `ImageOps.exif_transpose(img)`, followed by the crop's mode conversion (which commutes with
/// cropping and transposing).
pub fn open(raw: &[u8], max_pixels: i128) -> Result<Picture, OpenError> {
    let format = image::guess_format(raw).map_err(|_| unreadable("cannot identify image file"))?;
    if format == ImageFormat::Gif {
        return open_gif(raw, max_pixels);
    }
    if format == ImageFormat::Tiff
        && let Some(
            color @ (tiff::ColorType::GrayA(8)
            | tiff::ColorType::Multiband { bit_depth: 8, num_samples: 2 }
            | tiff::ColorType::Palette(8)
            | tiff::ColorType::CMYK(8)),
        ) = tiff_color(raw)
    {
        return open_tiff(raw, max_pixels, color);
    }
    // Pillow reads a PNG without its IEND chunk; the png crate wants it.
    let raw: Cow<'_, [u8]> = if format == ImageFormat::Png && !raw.ends_with(IEND) {
        Cow::Owned([raw, IEND].concat())
    } else {
        Cow::Borrowed(raw)
    };
    let raw = raw.as_ref();
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    reader.limits(Limits::no_limits());
    let mut decoder = reader.into_decoder().map_err(|err| match err {
        image::ImageError::Unsupported(_) => unreadable("cannot identify image file"),
        other => unreadable(other),
    })?;
    let (width, height) = decoder.dimensions();
    check_size(width, height, max_pixels)?;
    if format == ImageFormat::Jpeg && !jpeg_has_end_marker(raw) {
        // libjpeg needs the end-of-image marker, and Pillow refuses the file without it.
        return Err(unreadable("image file is truncated"));
    }
    let icc = decoder.icc_profile().ok().flatten().filter(|p| !p.is_empty());
    let orientation = orientation(&mut decoder, format);
    let image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    let (mode, transparency) = pillow_mode(raw, format, &image);
    let Converted { mode, data, trns, save_fails } = convert(&image, &mode, &transparency);
    Ok(transpose(Picture { mode, width, height, data, trns, icc, save_fails }, orientation))
}

/// An empty IEND chunk.
const IEND: &[u8] = b"\0\0\0\0IEND\xaeB`\x82";

/// Pillow's checks, in its order: the bomb limit at `Image.open`, then the adapter's limit.
fn check_size(width: u32, height: u32, max_pixels: i128) -> Result<(), OpenError> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels > 2 * PILLOW_MAX_IMAGE_PIXELS {
        return Err(OpenError::Unreadable(format!(
            "Image size ({pixels} pixels) exceeds limit of {} pixels, could be decompression bomb DOS attack.",
            2 * PILLOW_MAX_IMAGE_PIXELS
        )));
    }
    if i128::from(pixels) > max_pixels {
        return Err(OpenError::TooBig { width, height });
    }
    Ok(())
}

/// The EXIF orientation, or, with none, the XMP `tiff:Orientation` (Pillow's `getexif`).
fn orientation(decoder: &mut impl ImageDecoder, format: ImageFormat) -> Orientation {
    let exif = if format == ImageFormat::Tiff {
        // Pillow reads a TIFF's own orientation tag; the decoder reports it.
        match decoder.orientation() {
            Ok(Orientation::NoTransforms) | Err(_) => None,
            Ok(other) => Some(Some(other)),
        }
    } else {
        decoder.exif_metadata().ok().flatten().and_then(|chunk| exif_orientation(&chunk))
    };
    match exif {
        // A tag outside 1 to 8 transposes nothing, and the XMP is not read.
        Some(found) => found.unwrap_or(Orientation::NoTransforms),
        None => decoder
            .xmp_metadata()
            .ok()
            .flatten()
            .and_then(|xmp| xmp_orientation(&xmp))
            .and_then(Orientation::from_exif)
            .unwrap_or(Orientation::NoTransforms),
    }
}

/// The orientation tag of a TIFF-structured EXIF block as Pillow 12.3 reads it (`Exif.load`, then
/// `exif_transpose`'s lookup): None when the tag isn't stored (Pillow then asks the XMP), `Some(None)`
/// for a value Pillow doesn't transpose by.
///
/// Like `ImageFileDirectory_v2.load`: every `Exif\0\0` prefix is taken off; an entry of a type
/// Pillow has no loader for, or with no data, is skipped; a value longer than 4 bytes is read at its
/// offset; a read past the end ends the directory, keeping the tags read before it; a later
/// duplicate replaces an earlier one. The value is the first of its type's numbers, and transposes
/// when it equals 2 to 8 (so `6.0` and the rational `12/2` do, bytes and text never).
fn exif_orientation(chunk: &[u8]) -> Option<Option<Orientation>> {
    let mut data = chunk;
    while let Some(rest) = data.strip_prefix(b"Exif\0\0") {
        data = rest;
    }
    let big = match data.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let u16_at = |i: usize| -> Option<u16> {
        let b: [u8; 2] = data.get(i..i + 2)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b: [u8; 4] = data.get(i..i + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    // Pillow's accepted headers: 42 in either byte order, and big-endian 43, which it reads as an
    // ordinary TIFF (`ifh[2] == 43` is false there). Another header, a little-endian BigTIFF or a
    // short one makes Pillow raise (README); here it carries no orientation.
    let accepted = matches!((big, data.get(2..4)?), (_, [0, 42] | [42, 0]) | (true, [0, 43]));
    if data.len() < 8 || !accepted {
        return None;
    }
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = u16_at(ifd)?;
    let mut stored: Option<(u16, &[u8])> = None;
    for n in 0..usize::from(count) {
        let entry = ifd + 2 + 12 * n;
        let Some(raw) = data.get(entry..entry + 12) else { break };
        let (Some(tag), Some(typ), Some(units)) = (u16_at(entry), u16_at(entry + 2), u32_at(entry + 4))
        else {
            break;
        };
        let unit: u64 = match typ {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 | 16 => 8,
            _ => continue,
        };
        let size = u64::from(units) * unit;
        let value = if size > 4 {
            let offset = u64::from(u32_at(entry + 8)?);
            let range = usize::try_from(offset).ok().zip(usize::try_from(offset + size).ok());
            match range.and_then(|(from, to)| data.get(from..to)) {
                Some(value) => value,
                None => break,
            }
        } else {
            &raw[8..8 + usize::try_from(size).ok()?]
        };
        if value.is_empty() {
            continue;
        }
        if tag == 0x0112 {
            stored = Some((typ, value));
        }
    }
    let (typ, value) = stored?;
    Some(first_number_is(typ, value, big).and_then(Orientation::from_exif))
}

/// The orientation 1 to 8 that the first number of a TIFF value of type `typ` equals, if any.
fn first_number_is(typ: u16, v: &[u8], big: bool) -> Option<u8> {
    macro_rules! first {
        ($t:ty) => {{
            let b = v.get(..std::mem::size_of::<$t>())?.try_into().ok()?;
            if big { <$t>::from_be_bytes(b) } else { <$t>::from_le_bytes(b) }
        }};
    }
    let whole = |x: f64| (x.fract() == 0.0 && (1.0..=8.0).contains(&x)).then_some(x as i64);
    let n: i64 = match typ {
        3 => i64::from(first!(u16)),
        4 | 13 => i64::from(first!(u32)),
        6 => i64::from(first!(i8)),
        8 => i64::from(first!(i16)),
        9 => i64::from(first!(i32)),
        16 => i64::try_from(first!(u64)).ok()?,
        11 => whole(f64::from(first!(f32)))?,
        12 => whole(first!(f64))?,
        5 | 10 => {
            let (num, den) = if typ == 5 {
                (
                    i64::from(first!(u32)),
                    i64::from({
                        let b = v.get(4..8)?.try_into().ok()?;
                        if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
                    }),
                )
            } else {
                (
                    i64::from(first!(i32)),
                    i64::from({
                        let b = v.get(4..8)?.try_into().ok()?;
                        if big { i32::from_be_bytes(b) } else { i32::from_le_bytes(b) }
                    }),
                )
            };
            // IFDRational: NaN for a zero denominator, else the exact fraction.
            if den == 0 || num % den != 0 {
                return None;
            }
            num / den
        }
        _ => return None, // BYTE and UNDEFINED are bytes, ASCII is text
    };
    u8::try_from(n).ok().filter(|n| (1..=8).contains(n))
}

/// `re.search(rb'tiff:Orientation(="|>)([0-9])', xmp)`.
fn xmp_orientation(xmp: &[u8]) -> Option<u8> {
    const KEY: &[u8] = b"tiff:Orientation";
    let mut at = 0;
    while let Some(i) = xmp[at..].windows(KEY.len()).position(|w| w == KEY) {
        let rest = &xmp[at + i + KEY.len()..];
        let digit = match rest {
            [b'=', b'"', d, ..] | [b'>', d, ..] if d.is_ascii_digit() => Some(*d - b'0'),
            _ => None,
        };
        if digit.is_some() {
            return digit;
        }
        at += i + 1;
    }
    None
}

/// Whether an end-of-image marker follows the first scan (as `heimdall-imaging` checks).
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

/// The mode and transparency Pillow opens the file with.
fn pillow_mode(raw: &[u8], format: ImageFormat, image: &DynamicImage) -> (PillowMode, Transparency) {
    match format {
        ImageFormat::Png => png_mode(raw).unwrap_or_else(|| (generic_mode(image), Transparency::None)),
        ImageFormat::Bmp => (bmp_mode(raw).unwrap_or_else(|| generic_mode(image)), Transparency::None),
        ImageFormat::Tiff => (tiff_mode(raw).unwrap_or_else(|| generic_mode(image)), Transparency::None),
        ImageFormat::Pnm if matches!(raw.get(..2), Some(b"P1" | b"P4")) => {
            (PillowMode::Bilevel, Transparency::None)
        }
        _ => (generic_mode(image), Transparency::None),
    }
}

/// The mode for a decoded colour type, where the format says no more.
fn generic_mode(image: &DynamicImage) -> PillowMode {
    match image {
        DynamicImage::ImageLuma8(_) => PillowMode::L,
        DynamicImage::ImageLumaA8(_) => PillowMode::La,
        DynamicImage::ImageLuma16(_) => PillowMode::I16,
        DynamicImage::ImageRgba8(_) | DynamicImage::ImageRgba16(_) | DynamicImage::ImageLumaA16(_) => {
            PillowMode::Rgba
        }
        _ => PillowMode::Rgb,
    }
}

/// `PngImagePlugin`: the mode from IHDR, the transparency from tRNS.
fn png_mode(raw: &[u8]) -> Option<(PillowMode, Transparency)> {
    let depth = *raw.get(24)?;
    let color_type = *raw.get(25)?;
    let mode = match (color_type, depth) {
        (0, 1) => PillowMode::Bilevel,
        (0, 16) => PillowMode::I16,
        (0, _) => PillowMode::L,
        (2, _) => PillowMode::Rgb,
        (3, _) => PillowMode::P,
        (4, 8) => PillowMode::La,
        // "LA;16B" opens as RGBA.
        (4, _) | (6, _) => PillowMode::Rgba,
        _ => return None,
    };
    let trns = png_chunk(raw, b"tRNS");
    let be16 = |b: &[u8], i: usize| b.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]));
    let transparency = match (&mode, trns) {
        (_, None) => Transparency::None,
        (PillowMode::P, Some(t)) => {
            // `^\xff*\x00\xff*$`: one fully transparent entry, the rest opaque.
            let zeros = t.iter().filter(|&&b| b == 0).count();
            if zeros == 1 && t.iter().all(|&b| b == 0 || b == 0xFF) {
                // Pillow's convert to RGB carries the entry's colour along (black past the palette).
                let index = t.iter().position(|&b| b == 0).unwrap_or(0);
                let plte = png_chunk(raw, b"PLTE").unwrap_or_default();
                let c = plte.get(index * 3..index * 3 + 3).unwrap_or(&[0, 0, 0]);
                Transparency::Rgb(u16::from(c[0]), u16::from(c[1]), u16::from(c[2]))
            } else if zeros == 0 && t.iter().all(|&b| b == 0xFF) {
                Transparency::None
            } else {
                Transparency::PerEntry
            }
        }
        (PillowMode::Bilevel | PillowMode::L | PillowMode::I16, Some(t)) => {
            be16(t, 0).map_or(Transparency::None, Transparency::Single)
        }
        (PillowMode::Rgb, Some(t)) => match (be16(t, 0), be16(t, 2), be16(t, 4)) {
            (Some(r), Some(g), Some(b)) => Transparency::Rgb(r, g, b),
            _ => Transparency::None,
        },
        _ => Transparency::None,
    };
    Some((mode, transparency))
}

/// The data of the first chunk of this type before IDAT.
fn png_chunk<'a>(raw: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    let mut i = 8;
    while i + 8 <= raw.len() {
        let n = u32::from_be_bytes(raw[i..i + 4].try_into().ok()?) as usize;
        let name = &raw[i + 4..i + 8];
        if name == b"IDAT" {
            return None;
        }
        if name == kind {
            return raw.get(i + 8..i + 8 + n);
        }
        i = i.checked_add(12 + n)?;
    }
    None
}

/// `BmpImagePlugin`: a palette of greys opens as "1" or "L", 32 bits with an alpha bit field as
/// RGBA.
fn bmp_mode(raw: &[u8]) -> Option<PillowMode> {
    let u16_at = |i: usize| raw.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |i: usize| raw.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    let header = u32_at(14)? as usize;
    let (bits, compression, colors, entry) =
        if header == 12 { (u16_at(24)?, 0, 0, 3) } else { (u16_at(28)?, u32_at(30)?, u32_at(46)?, 4) };
    match bits {
        1 | 2 | 4 | 8 => {
            let colors = if colors == 0 { 1u32 << bits } else { colors } as usize;
            let indices: Vec<usize> = if colors == 2 { vec![0, 255] } else { (0..colors).collect() };
            let palette = 14 + header;
            let grey = indices.iter().enumerate().all(|(ind, &val)| {
                raw.get(palette + ind * entry..palette + ind * entry + 3)
                    .is_some_and(|rgb| rgb.iter().all(|&c| usize::from(c) == val))
            });
            Some(match (grey, colors) {
                (true, 2) => PillowMode::Bilevel,
                (true, _) => PillowMode::L,
                (false, _) => PillowMode::P,
            })
        }
        32 if compression == 3 || compression == 6 => {
            // Masks in the header (V2 and later) or after it (BITMAPINFOHEADER; alpha only with
            // BI_ALPHABITFIELDS).
            let masks: Option<[u32; 4]> = if header >= 56 || (header == 40 && compression == 6) {
                Some([u32_at(54)?, u32_at(58)?, u32_at(62)?, u32_at(66)?])
            } else if header == 40 {
                Some([u32_at(54)?, u32_at(58)?, u32_at(62)?, 0])
            } else {
                None
            };
            let alpha = matches!(
                masks?,
                [0xFF00_0000, 0xFF_0000, 0xFF00, 0xFF]
                    | [0xFF, 0xFF00, 0xFF_0000, 0xFF00_0000]
                    | [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000]
                    | [0xFF00_0000, 0xFF00, 0xFF, 0xFF_0000]
                    | [0, 0, 0, 0]
            );
            Some(if alpha { PillowMode::Rgba } else { PillowMode::Rgb })
        }
        _ => Some(PillowMode::Rgb),
    }
}

fn tiff_color(raw: &[u8]) -> Option<tiff::ColorType> {
    tiff::decoder::Decoder::new(Cursor::new(raw)).ok()?.colortype().ok()
}

/// `TiffImagePlugin`: the mode from the first directory's colour type.
fn tiff_mode(raw: &[u8]) -> Option<PillowMode> {
    use tiff::ColorType;
    Some(match tiff_color(raw)? {
        ColorType::Gray(1) => PillowMode::Bilevel,
        ColorType::Gray(16) => PillowMode::I16,
        ColorType::Gray(_) => PillowMode::L,
        ColorType::GrayA(_) | ColorType::Multiband { num_samples: 2, .. } => PillowMode::La,
        ColorType::RGBA(_) => PillowMode::Rgba,
        ColorType::Palette(_) => PillowMode::P,
        _ => PillowMode::Rgb,
    })
}

/// Pillow loads 16-bit samples into 8-bit modes by their high byte.
fn high(v: u16) -> u8 {
    (v >> 8) as u8
}

/// "I;16" to RGB clips at 255.
fn clip16(v: u16) -> u8 {
    v.min(255) as u8
}

/// The crop's conversion: the mode it is written in, its samples and its tRNS chunk.
fn convert(image: &DynamicImage, mode: &PillowMode, transparency: &Transparency) -> Converted {
    let be = |vals: &[u16]| vals.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let plain = |(mode, data, trns): (Mode, Vec<u8>, Option<Vec<u8>>)| Converted {
        mode,
        data,
        trns,
        save_fails: None,
    };
    plain(match mode {
        PillowMode::L => {
            let trns = match transparency {
                Transparency::Single(v) => Some(be(&[*v])),
                _ => None,
            };
            (Mode::L, grey(image), trns)
        }
        PillowMode::La => (Mode::La, grey_alpha(image), None),
        PillowMode::Bilevel | PillowMode::I16 => {
            if matches!(transparency, Transparency::Single(_)) {
                // Pillow keeps the grey value, and its PNG writer then fails to unpack it as RGB.
                return Converted {
                    mode: Mode::Rgb,
                    data: rgb(image),
                    trns: None,
                    save_fails: Some("ValueError: transparency for RGB must be list or tuple".to_owned()),
                };
            }
            (Mode::Rgb, rgb(image), None)
        }
        PillowMode::Rgb => {
            let trns = match transparency {
                Transparency::Rgb(r, g, b) => Some(be(&[*r, *g, *b])),
                _ => None,
            };
            (Mode::Rgb, rgb(image), trns)
        }
        // A palette image's pixels arrive expanded; the alpha the decoder adds from tRNS goes.
        PillowMode::P => {
            let trns = match transparency {
                Transparency::Rgb(r, g, b) => Some(be(&[*r, *g, *b])),
                _ => None,
            };
            (Mode::Rgb, rgb(image), trns)
        }
        PillowMode::Rgba => (Mode::Rgba, rgba(image), None),
    })
}

/// What [`convert`] gives.
struct Converted {
    mode: Mode,
    data: Vec<u8>,
    trns: Option<Vec<u8>>,
    save_fails: Option<String>,
}

fn grey(image: &DynamicImage) -> Vec<u8> {
    match image {
        DynamicImage::ImageLuma8(b) => b.as_raw().clone(),
        DynamicImage::ImageLumaA8(b) => b.as_raw().chunks_exact(2).map(|p| p[0]).collect(),
        DynamicImage::ImageLuma16(b) => b.as_raw().iter().map(|&v| high(v)).collect(),
        DynamicImage::ImageLumaA16(b) => b.as_raw().chunks_exact(2).map(|p| high(p[0])).collect(),
        // a palette of greys: every channel holds the grey
        other => other.to_rgb8().as_raw().chunks_exact(3).map(|p| p[0]).collect(),
    }
}

fn grey_alpha(image: &DynamicImage) -> Vec<u8> {
    match image {
        DynamicImage::ImageLumaA8(b) => b.as_raw().clone(),
        DynamicImage::ImageLumaA16(b) => b.as_raw().iter().map(|&v| high(v)).collect(),
        other => other.to_luma_alpha8().into_raw(),
    }
}

fn rgb(image: &DynamicImage) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.width() as usize * image.height() as usize * 3);
    match image {
        DynamicImage::ImageLuma8(b) => b.as_raw().iter().for_each(|&v| out.extend([v, v, v])),
        DynamicImage::ImageLumaA8(b) => b.as_raw().chunks_exact(2).for_each(|p| out.extend([p[0]; 3])),
        DynamicImage::ImageLuma16(b) => b.as_raw().iter().for_each(|&v| out.extend([clip16(v); 3])),
        DynamicImage::ImageLumaA16(b) => {
            b.as_raw().chunks_exact(2).for_each(|p| out.extend([clip16(p[0]); 3]))
        }
        DynamicImage::ImageRgb8(b) => out.extend_from_slice(b.as_raw()),
        DynamicImage::ImageRgba8(b) => b.as_raw().chunks_exact(4).for_each(|p| out.extend(&p[..3])),
        DynamicImage::ImageRgb16(b) => out.extend(b.as_raw().iter().map(|&v| high(v))),
        DynamicImage::ImageRgba16(b) => {
            b.as_raw().chunks_exact(4).for_each(|p| out.extend(p[..3].iter().map(|&v| high(v))))
        }
        other => out = other.to_rgb8().into_raw(),
    }
    out
}

fn rgba(image: &DynamicImage) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.width() as usize * image.height() as usize * 4);
    match image {
        DynamicImage::ImageRgba8(b) => out.extend_from_slice(b.as_raw()),
        DynamicImage::ImageRgba16(b) => out.extend(b.as_raw().iter().map(|&v| high(v))),
        DynamicImage::ImageLumaA16(b) => b.as_raw().chunks_exact(2).for_each(|p| {
            let l = high(p[0]);
            out.extend([l, l, l, high(p[1])]);
        }),
        DynamicImage::ImageLumaA8(b) => {
            b.as_raw().chunks_exact(2).for_each(|p| out.extend([p[0], p[0], p[0], p[1]]))
        }
        DynamicImage::ImageRgb8(b) => {
            b.as_raw().chunks_exact(3).for_each(|p| out.extend([p[0], p[1], p[2], 255]))
        }
        other => out = other.to_rgba8().into_raw(),
    }
    out
}

/// `exif_transpose`: the orientation applied to the converted samples.
fn transpose(picture: Picture, orientation: Orientation) -> Picture {
    if orientation == Orientation::NoTransforms {
        return picture;
    }
    let Picture { mode, width, height, ref data, .. } = picture;
    let n = mode.bands();
    let (w, h) = (width as usize, height as usize);
    // Where output pixel (x, y) of the transposed image reads from.
    let swaps = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let (ow, oh) = if swaps { (h, w) } else { (w, h) };
    let mut out = vec![0u8; data.len()];
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match orientation {
                Orientation::FlipHorizontal => (w - 1 - x, y),
                Orientation::Rotate180 => (w - 1 - x, h - 1 - y),
                Orientation::FlipVertical => (x, h - 1 - y),
                // EXIF 5, Pillow's TRANSPOSE
                Orientation::Rotate90FlipH => (y, x),
                // EXIF 6, ROTATE_270 (shown turned 90° clockwise)
                Orientation::Rotate90 => (y, h - 1 - x),
                // EXIF 7, TRANSVERSE
                Orientation::Rotate270FlipH => (w - 1 - y, h - 1 - x),
                // EXIF 8, ROTATE_90
                Orientation::Rotate270 => (w - 1 - y, x),
                Orientation::NoTransforms => (x, y),
            };
            let (src, dst) = ((sy * w + sx) * n, (y * ow + x) * n);
            out[dst..dst + n].copy_from_slice(&data[src..src + n]);
        }
    }
    Picture { width: ow as u32, height: oh as u32, data: out, ..picture }
}

/// The TIFF colour types the `image` crate doesn't read as Pillow does, from the `tiff` crate's
/// samples: grey with alpha, an 8-bit palette (Pillow keeps each colour map entry's high byte) and
/// CMYK (Pillow's `cmyk2rgb`).
fn open_tiff(raw: &[u8], max_pixels: i128, color: tiff::ColorType) -> Result<Picture, OpenError> {
    use tiff::tags::Tag;
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(raw))
        .map_err(unreadable)?
        .with_limits(tiff::decoder::Limits::unlimited());
    let (width, height) = decoder.dimensions().map_err(unreadable)?;
    check_size(width, height, max_pixels)?;
    let icc = match decoder.find_tag(Tag::IccProfile) {
        Ok(Some(value)) => value.into_u8_vec().ok().filter(|p| !p.is_empty()),
        _ => None,
    };
    let orientation = decoder
        .find_tag_unsigned::<u8>(Tag::Orientation)
        .ok()
        .flatten()
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms);
    let colormap = match color {
        tiff::ColorType::Palette(_) => Some(decoder.get_tag_u16_vec(Tag::ColorMap).map_err(unreadable)?),
        _ => None,
    };
    let tiff::decoder::DecodingResult::U8(samples) = decoder.read_image().map_err(unreadable)? else {
        return Err(unreadable("unsupported sample format"));
    };
    let (mode, data) = match color {
        // Grey with one extra sample, which Pillow reads as alpha.
        tiff::ColorType::GrayA(_) | tiff::ColorType::Multiband { .. } => (Mode::La, samples),
        tiff::ColorType::Palette(_) => {
            let map = colormap.unwrap_or_default();
            let n = map.len() / 3;
            let entry = |c: usize, i: usize| map.get(c * n + i).map_or(0, |&v| high(v));
            (Mode::Rgb, samples.iter().flat_map(|&i| [0, 1, 2].map(|c| entry(c, usize::from(i)))).collect())
        }
        _ => (Mode::Rgb, samples.chunks_exact(4).flat_map(cmyk_to_rgb).collect()),
    };
    let picture = Picture { mode, width, height, data, trns: None, icc, save_fails: None };
    Ok(transpose(picture, orientation))
}

/// Pillow's `cmyk2rgb`.
fn cmyk_to_rgb(p: &[u8]) -> [u8; 3] {
    let nk = 255 - u32::from(p[3]);
    let muldiv255 = |a: u32, b: u32| {
        let tmp = a * b + 128;
        ((tmp >> 8) + tmp) >> 8
    };
    [0, 1, 2].map(|c| nk.saturating_sub(muldiv255(u32::from(p[c]), nk)) as u8)
}

/// `GifImagePlugin`'s first frame: "L" when there is no palette or the palette is the grey ramp,
/// else "P"; the frame on a canvas of the transparent index (else 0), grown to fit the frame.
fn open_gif(raw: &[u8], max_pixels: i128) -> Result<Picture, OpenError> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    options.set_memory_limit(gif::MemoryLimit::Unlimited);
    options.check_frame_consistency(false);
    let mut decoder = options.read_info(Cursor::new(raw)).map_err(unreadable)?;
    let (screen_w, screen_h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    check_size(screen_w, screen_h, max_pixels)?;
    let global = decoder.global_palette().map(<[u8]>::to_vec);
    let icc = decoder.icc_profile().map(<[u8]>::to_vec).filter(|p| !p.is_empty());
    let frame = decoder
        .read_next_frame()
        .map_err(unreadable)?
        .ok_or_else(|| unreadable("image not found in GIF frame"))?
        .clone();
    let needed = |p: &[u8]| p.chunks(3).enumerate().any(|(i, c)| c.iter().any(|&v| usize::from(v) != i));
    let palette = match &frame.palette {
        Some(local) if needed(local) => Some(local.clone()),
        Some(_) => None,
        None => global.filter(|g| needed(g)),
    };
    let (x0, y0) = (u32::from(frame.left), u32::from(frame.top));
    let (fw, fh) = (u32::from(frame.width), u32::from(frame.height));
    let (width, height) = (screen_w.max(x0 + fw), screen_h.max(y0 + fh));
    if (width, height) != (screen_w, screen_h) {
        check_size(width, height, i128::MAX)?;
    }
    let fill = frame.transparent.unwrap_or(0);
    let mut indices = vec![fill; width as usize * height as usize];
    for y in 0..fh as usize {
        let row = &frame.buffer[y * fw as usize..(y + 1) * fw as usize];
        let start = (y + y0 as usize) * width as usize + x0 as usize;
        indices[start..start + fw as usize].copy_from_slice(row);
    }
    let (mode, data, trns) = match &palette {
        None => (Mode::L, indices, frame.transparent.map(|t| u16::from(t).to_be_bytes().to_vec())),
        Some(p) => {
            let color = |i: u8| -> [u8; 3] {
                let at = usize::from(i) * 3;
                p.get(at..at + 3).map_or([0, 0, 0], |c| [c[0], c[1], c[2]])
            };
            let data = indices.iter().flat_map(|&i| color(i)).collect();
            let trns = frame
                .transparent
                .map(|t| color(t).iter().flat_map(|&c| u16::from(c).to_be_bytes()).collect());
            (Mode::Rgb, data, trns)
        }
    };
    Ok(Picture { mode, width, height, data, trns, icc, save_fails: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_orientation_reads_as_pillow_does() {
        // MM header, IFD at 8 with one entry: tag 0x0112, `typ`, `count`, 4 value bytes; then `tail`.
        let exif = |typ: u16, count: u32, value: [u8; 4], tail: &[u8]| {
            let mut b = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12".to_vec();
            b.extend(typ.to_be_bytes());
            b.extend(count.to_be_bytes());
            b.extend(value);
            b.extend([0; 4]);
            b.extend(tail);
            b
        };
        let six = Some(Some(Orientation::Rotate90));
        assert_eq!(exif_orientation(&exif(3, 1, [0, 6, 0, 0], b"")), six);
        assert_eq!(exif_orientation(&exif(4, 1, [0, 0, 0, 6], b"")), six); // LONG
        assert_eq!(exif_orientation(&exif(11, 1, 6.0f32.to_be_bytes(), b"")), six); // FLOAT 6.0
        // RATIONAL 12/2 at offset 26, after the directory
        assert_eq!(exif_orientation(&exif(5, 1, [0, 0, 0, 26], &[0, 0, 0, 12, 0, 0, 0, 2])), six);
        assert_eq!(exif_orientation(&exif(1, 1, [6, 0, 0, 0], b"")), Some(None)); // BYTE: bytes
        // a count running past the data ends the directory before the tag is kept
        assert_eq!(exif_orientation(&exif(3, 214, [0, 5, 0, 0], b"")), None);
        assert_eq!(exif_orientation(&exif(3, 0, [0, 6, 0, 0], b"")), None); // no data: skipped
        assert_eq!(exif_orientation(&exif(14, 1, [0, 6, 0, 0], b"")), None); // no loader: skipped
    }

    #[test]
    fn xmp_orientation_reads_both_spellings() {
        assert_eq!(xmp_orientation(br#"<d tiff:Orientation="6"/>"#), Some(6));
        assert_eq!(xmp_orientation(b"<tiff:Orientation>8</tiff:Orientation>"), Some(8));
        assert_eq!(xmp_orientation(b"tiff:Orientation='6' tiff:Orientation=\"3\""), Some(3));
        assert_eq!(xmp_orientation(b"none"), None);
    }
}
