//! Pure functions (04 §3 rule 2), no I/O: the URL input check, the image check and the redirect
//! arithmetic of `media_thumbs/adapter.py`.

use std::io::Cursor;

use image::{ImageDecoder, ImageFormat, ImageReader, Limits};

/// pydantic's `HttpUrl` limit, counted in bytes of the input.
pub const URL_MAX_LENGTH: usize = 2083;

/// Pillow's `Image.MAX_IMAGE_PIXELS`; `Image.open` refuses more than twice as many.
const PILLOW_MAX_IMAGE_PIXELS: u64 = 1024 * 1024 * 1024 / 4 / 3;

/// One thumbnail is left out (`Skip` in the reference); `retryable` when trying again later might
/// work. `reason` goes to the run's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip {
    pub reason: String,
    pub retryable: bool,
}

impl Skip {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), retryable: false }
    }

    pub fn retryable(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), retryable: true }
    }
}

/// An `HttpUrl` as pydantic-core reads it: at most [`URL_MAX_LENGTH`] bytes of input, parsed by the
/// WHATWG parser of the `url` crate (the one pydantic-core uses), scheme `http` or `https`, a host.
/// The value is the serialised URL (`str(url)`); the error is pydantic's message. The same rules as
/// `heimdall-fusion`'s `http_url` (an adapter may not depend on it).
pub fn http_url(value: &serde_json::Value) -> Result<String, String> {
    let serde_json::Value::String(text) = value else {
        return Err("URL input should be a string or URL".to_owned());
    };
    if text.len() > URL_MAX_LENGTH {
        return Err(format!("URL should have at most {URL_MAX_LENGTH} characters"));
    }
    if text.is_empty() {
        return Err("Input should be a valid URL, input is empty".to_owned());
    }
    let parsed = url::Url::parse(text).map_err(|e| format!("Input should be a valid URL, {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("URL scheme should be 'http' or 'https'".to_owned());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Input should be a valid URL, empty host".to_owned());
    }
    Ok(keep_caret_in_path(text, &parsed))
}

/// pydantic-core bundles a `url` release from before the WHATWG URL standard added `^` to the path
/// percent-encode set, so a literal `^` in the path stays `^` there; the `url` crate of this
/// workspace writes `%5E`. The path is taken from a second parse where each literal `^` is a marker
/// character, then the marker's encoding is turned back into `^` (as `heimdall-fusion` does).
fn keep_caret_in_path(text: &str, parsed: &url::Url) -> String {
    use url::Position;
    let serialised = parsed.as_str();
    if !text.contains('^') {
        return serialised.to_owned();
    }
    let lower = text.to_lowercase();
    let Some(marker) = ['\u{e000}', '\u{e001}', '\u{e002}', '\u{e003}'].into_iter().find(|m| {
        let encoded: String = m.to_string().bytes().map(|b| format!("%{b:02x}")).collect();
        !text.contains(*m) && !lower.contains(&encoded)
    }) else {
        return serialised.to_owned();
    };
    let encoded: String = marker.to_string().bytes().map(|b| format!("%{b:02X}")).collect();
    let Ok(marked) = url::Url::parse(&text.replace('^', &marker.to_string())) else {
        return serialised.to_owned();
    };
    let path = marked[Position::BeforePath..Position::AfterPath].replace(&encoded, "^");
    format!("{}{path}{}", &parsed[..Position::BeforePath], &parsed[Position::AfterPath..])
}

/// The formats the adapter keeps, with the MIME type it captures them as (`ACCEPTED`).
pub fn accepted_mime(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Png => Some("image/png"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::Bmp => Some("image/bmp"),
        _ => None,
    }
}

/// Pillow's name for a format the adapter refuses (`img.format`).
fn pillow_format_name(format: ImageFormat) -> String {
    match format {
        ImageFormat::Pnm => "PPM".to_owned(),
        ImageFormat::Ico => "ICO".to_owned(),
        ImageFormat::Tiff => "TIFF".to_owned(),
        other => other.extensions_str().first().map_or_else(|| format!("{other:?}"), |e| e.to_uppercase()),
    }
}

/// `image_kind(raw, max_pixels)`: `(mime, width, height)` of a thumbnail Pillow can read, or the
/// [`Skip`] for anything else. The size is checked before any pixel is decoded (decompression
/// bombs), then the first frame is decoded in full, as Pillow's `load()` does.
pub fn image_kind(raw: &[u8], max_pixels: i64) -> Result<(&'static str, u32, u32), Skip> {
    let not_an_image = |why: &str| Skip::new(format!("not an image: {why}"));
    let format = image::guess_format(raw).map_err(|_| not_an_image("cannot identify image file"))?;
    let Some(mime) = accepted_mime(format) else {
        return Err(Skip::new(format!("not a supported image ({})", pillow_format_name(format))));
    };
    if format == ImageFormat::Jpeg && is_mpo(raw) {
        return Err(Skip::new("not a supported image (MPO)"));
    }
    if format == ImageFormat::WebP && !webp_complete(raw) {
        // Pillow's WebP plugin opens through libwebp's demuxer, which needs the whole file.
        return Err(not_an_image("could not create decoder object"));
    }
    // Pillow stops reading a PNG once it has the pixels, so it doesn't miss what a dropped
    // connection took after them (the zlib checksum, the last CRC, IEND); the `png` crate does.
    let completed;
    let raw = if format == ImageFormat::Png && !raw.ends_with(PNG_IEND) {
        completed = png_completed(raw);
        completed.as_slice()
    } else {
        raw
    };
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    // The pixel count below is the limit; the decoder's own allocation cap refuses images Pillow opens.
    reader.limits(Limits::no_limits());
    let decoder = reader.into_decoder().map_err(|e| not_an_image(&e.to_string()))?;
    let (width, height) = match format {
        ImageFormat::Gif => gif_size(raw).ok_or_else(|| not_an_image("image not found in GIF frame"))?,
        _ => decoder.dimensions(),
    };
    let pixels = u64::from(width) * u64::from(height);
    if pixels > 2 * PILLOW_MAX_IMAGE_PIXELS {
        // `Image.open` refuses it before the adapter looks at the size.
        return Err(not_an_image(&format!(
            "Image size ({pixels} pixels) exceeds limit of {} pixels, could be decompression bomb DOS attack.",
            2 * PILLOW_MAX_IMAGE_PIXELS
        )));
    }
    if i128::from(pixels) > i128::from(max_pixels) {
        return Err(Skip::new(format!("{width}x{height} is too big for a thumbnail")));
    }
    if format == ImageFormat::Jpeg && !jpeg_has_end_marker(raw) {
        // libjpeg needs the end-of-image marker, and Pillow refuses the file without it.
        return Err(not_an_image("image file is truncated"));
    }
    if format == ImageFormat::Gif && !gif_first_frame_complete(raw) {
        return Err(not_an_image("image file is truncated"));
    }
    image::DynamicImage::from_decoder(decoder).map_err(|e| not_an_image(&e.to_string()))?;
    Ok((mime, width, height))
}

/// A PNG's last chunk: IEND, empty, with its CRC.
const PNG_IEND: &[u8] = b"\0\0\0\0IEND\xaeB`\x82";

/// A PNG cut short, made whole as far as Pillow reads it: a last chunk cut inside its data keeps
/// the data it has (with its length and CRC made to fit), and IEND is added.
fn png_completed(raw: &[u8]) -> Vec<u8> {
    let mut at = 8;
    while at + 8 <= raw.len() {
        let length = u32::from_be_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]) as usize;
        let end = at.saturating_add(12).saturating_add(length);
        if end > raw.len() {
            let kind = &raw[at + 4..at + 8];
            let data = &raw[at + 8..raw.len().min(at + 8 + length)];
            let mut out = raw[..at].to_vec();
            out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&crc32(&[kind, data].concat()).to_be_bytes());
            out.extend_from_slice(PNG_IEND);
            return out;
        }
        at = end;
    }
    [&raw[..at.min(raw.len())], PNG_IEND].concat()
}

/// CRC-32 (ISO-HDLC), as PNG chunks carry it.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Whether a GIF holds all the data blocks of its first frame (Pillow's decoder needs them all).
fn gif_first_frame_complete(raw: &[u8]) -> bool {
    let walk = || -> Option<()> {
        let flags = *raw.get(10)?;
        let mut i = 13;
        if flags & 0x80 != 0 {
            i += 3 << ((flags & 7) + 1);
        }
        let skip_blocks = |mut i: usize| -> Option<usize> {
            loop {
                let n = usize::from(*raw.get(i)?);
                i += 1 + n;
                if n == 0 {
                    return Some(i);
                }
            }
        };
        loop {
            match *raw.get(i)? {
                0x21 => i = skip_blocks(i + 2)?,
                0x2C => {
                    let local = *raw.get(i + 9)?;
                    i += 10;
                    if local & 0x80 != 0 {
                        i += 3 << ((local & 7) + 1);
                    }
                    raw.get(i)?; // LZW minimum code size
                    skip_blocks(i + 1)?;
                    return Some(());
                }
                _ => return None,
            }
        }
    };
    walk().is_some()
}

/// Whether the RIFF container holds all the bytes its header announces.
fn webp_complete(raw: &[u8]) -> bool {
    raw.get(4..8)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .and_then(|n| usize::try_from(n).ok())
        .is_some_and(|n| n.saturating_add(8) <= raw.len())
}

/// Whether an end-of-image marker follows the first scan (as `heimdall-imaging` checks it).
/// Segments before the scan are skipped by their length, so a thumbnail inside EXIF doesn't count;
/// inside entropy-coded data a 0xFF byte is always followed by 0x00 or a restart or scan marker,
/// so 0xFF 0xD9 there is the real end.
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

/// The JPEG segments before the first scan: `(marker, payload)`.
fn jpeg_segments(raw: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let mut i = 2;
    while i + 4 <= raw.len() && raw[i] == 0xFF {
        let marker = raw[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let length = usize::from(u16::from_be_bytes([raw[i + 2], raw[i + 3]]));
        let Some(payload) = raw.get(i + 4..i + 2 + length.max(2)) else { break };
        out.push((marker, payload));
        i += 2 + length;
    }
    out
}

/// Pillow opens a JPEG as "MPO" when its APP2 "MPF" index names more than one image, every entry a
/// JPEG, and no APP1 segment marks it Ultra HDR (`jpeg_factory`). A malformed index stays "JPEG".
fn is_mpo(raw: &[u8]) -> bool {
    let segments = jpeg_segments(raw);
    if segments.iter().any(|(m, p)| *m == 0xE1 && p.windows(16).any(|w| w == b" hdrgm:Version=\"")) {
        return false;
    }
    // Pillow keeps the first MPF segment.
    let Some((_, payload)) = segments.iter().find(|(m, p)| *m == 0xE2 && p.starts_with(b"MPF\0")) else {
        return false;
    };
    mp_image_count(&payload[4..]).is_some_and(|n| n > 1)
}

/// The number of images (tag 0xB001) of an MP index (a TIFF header and IFD), when every one of
/// its entries (tag 0xB002, 16 bytes each) is a JPEG; `None` when the index can't be read.
fn mp_image_count(tiff: &[u8]) -> Option<u32> {
    let big = tiff.starts_with(b"MM\0*");
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(at..at + 2)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(at..at + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let entries = usize::from(u16_at(ifd)?);
    let mut count = None;
    let mut mp_entries: Option<(usize, usize)> = None;
    for n in 0..entries {
        let at = ifd + 2 + 12 * n;
        let tag = u16_at(at)?;
        let length = usize::try_from(u32_at(at + 4)?).ok()?;
        match tag {
            0xB001 => count = Some(u32_at(at + 8)?),
            0xB002 => mp_entries = Some((usize::try_from(u32_at(at + 8)?).ok()?, length)),
            _ => {}
        }
    }
    let count = count?;
    let (offset, length) = mp_entries?;
    let table = tiff.get(offset..offset.checked_add(length)?)?;
    for n in 0..usize::try_from(count).ok()? {
        let at = n * 16;
        let b: [u8; 4] = table.get(at..at + 4)?.try_into().ok()?;
        let attribute = if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
        if (attribute >> 24) & 7 != 0 {
            return None; // "unsupported picture format in MPO": Pillow keeps it a JPEG
        }
    }
    Some(count)
}

/// Pillow's size of a GIF once its first frame is read: the logical screen, grown to hold the
/// first frame when that reaches past it.
fn gif_size(raw: &[u8]) -> Option<(u32, u32)> {
    let le = |at: usize| -> Option<u32> {
        Some(u32::from(u16::from_le_bytes(raw.get(at..at + 2)?.try_into().ok()?)))
    };
    let (mut width, mut height) = (le(6)?, le(8)?);
    let flags = *raw.get(10)?;
    let mut i = 13;
    if flags & 0x80 != 0 {
        i += 3 << ((flags & 7) + 1);
    }
    loop {
        match *raw.get(i)? {
            0x21 => {
                i += 2;
                loop {
                    let n = usize::from(*raw.get(i)?);
                    i += 1 + n;
                    if n == 0 {
                        break;
                    }
                }
            }
            0x2C => {
                let (x0, y0) = (le(i + 1)?, le(i + 3)?);
                let (w, h) = (le(i + 5)?, le(i + 7)?);
                width = width.max(x0 + w);
                height = height.max(y0 + h);
                return Some((width, height));
            }
            _ => return None,
        }
    }
}

/// httpx's redirect statuses (`Response.is_redirect`, with a `Location`).
pub fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// What a redirect leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hop {
    /// The next URL to try (`urljoin(url, location)`).
    Next(String),
    /// httpx can't read the `Location`: its `RemoteProtocolError`, a retryable skip.
    Unreadable,
    /// httpx raises `InvalidURL` building the redirect it would follow, even with
    /// `follow_redirects=False`: the reference's run crashes with this message.
    Crash(String),
}

/// The URL a redirect from `url` to `location` leads to.
///
/// httpx builds the redirect request for every redirect response before the adapter sees it. A
/// `Location` with a scheme, no `//` authority and a path not starting with `/` (`javascript:x`,
/// `mailto:a@b`, `localhost:8080/x`) makes it raise `InvalidURL`, which the adapter doesn't catch;
/// one its parser refuses is a `RemoteProtocolError` (the WHATWG parser stands in for httpx's).
/// Otherwise the adapter joins the two with `urljoin` (whose `ValueError` it doesn't catch either).
pub fn redirect(url: &str, location: &str) -> Hop {
    if httpx_crashes_on(location) {
        return Hop::Crash("InvalidURL: For absolute URLs, path must be empty or begin with '/'".to_owned());
    }
    if url::Url::parse(url).and_then(|base| base.join(location)).is_err() {
        return Hop::Unreadable;
    }
    match heimdall_adapter_sdk::pyurl::urljoin(url, location) {
        Ok(next) => Hop::Next(next),
        Err(e) => Hop::Crash(format!("ValueError: {e}")),
    }
}

fn httpx_crashes_on(location: &str) -> bool {
    let Some((scheme, rest)) = location.split_once(':') else { return false };
    let mut chars = scheme.chars();
    let is_scheme = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !is_scheme || scheme.contains(['/', '?', '#']) || rest.starts_with("//") {
        return false;
    }
    let path = rest.split(['?', '#']).next().unwrap_or("");
    !path.is_empty() && !path.starts_with('/')
}

/// Python's `int(value)` for a config value: an int, a float cut toward zero, a bool, or a string
/// of digits (spaces around and `_` between digits allowed).
pub fn py_int(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Bool(b) => Some(i64::from(*b)),
        serde_json::Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?.trunc();
            #[allow(clippy::cast_possible_truncation)] // checked to be in range
            (f.is_finite() && f.abs() < 9.2e18).then_some(f as i64)
        }),
        serde_json::Value::String(text) => {
            let text = text.trim();
            let (sign, digits) = match text.strip_prefix('-') {
                Some(rest) => (-1, rest),
                None => (1, text.strip_prefix('+').unwrap_or(text)),
            };
            let valid = !digits.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__")
                && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
            if !valid {
                return None;
            }
            digits.replace('_', "").parse::<i64>().ok().map(|n| sign * n)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn urls_read_as_pydantic_reads_them() {
        assert_eq!(http_url(&json!("http://example.com")).unwrap(), "http://example.com/");
        assert_eq!(http_url(&json!("http://example.com/a^b")).unwrap(), "http://example.com/a^b");
        assert_eq!(http_url(&json!("ftp://x/")).unwrap_err(), "URL scheme should be 'http' or 'https'");
        assert_eq!(http_url(&json!(1)).unwrap_err(), "URL input should be a string or URL");
    }

    #[test]
    fn redirects_join_or_crash_as_httpx_and_urljoin_do() {
        let base = "http://cdn.example.net/dir/m";
        assert_eq!(redirect(base, "final"), Hop::Next("http://cdn.example.net/dir/final".to_owned()));
        assert_eq!(redirect(base, "http:/x"), Hop::Next("http://cdn.example.net/x".to_owned()));
        assert_eq!(redirect(base, "http:"), Hop::Next(base.to_owned()));
        assert!(matches!(redirect(base, "javascript:alert(1)"), Hop::Crash(_)));
        assert!(matches!(redirect(base, "localhost:8080/x"), Hop::Crash(_)));
        assert_eq!(redirect(base, "http://[::1/x"), Hop::Unreadable);
    }

    #[test]
    fn config_ints_read_as_python_int_reads_them() {
        assert_eq!(py_int(&json!(3)), Some(3));
        assert_eq!(py_int(&json!(3.9)), Some(3));
        assert_eq!(py_int(&json!(-3.9)), Some(-3));
        assert_eq!(py_int(&json!(" 1_000 ")), Some(1000));
        assert_eq!(py_int(&json!("1.5")), None);
        assert_eq!(py_int(&json!(true)), Some(1));
        assert_eq!(py_int(&json!(null)), None);
    }

    #[test]
    fn non_images_are_skipped() {
        assert_eq!(image_kind(b"", 100).unwrap_err().reason, "not an image: cannot identify image file");
        assert!(!image_kind(b"<html>", 100).unwrap_err().retryable);
    }
}
