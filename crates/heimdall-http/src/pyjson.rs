//! The byte formats the Python API writes with its standard library, so clients that kept a cursor
//! or parse an event stream see the same text: `json.dumps` with its defaults (ASCII only, `repr`
//! floats), `json.loads` of bytes, and URL-safe base64 as `base64.urlsafe_b64decode` reads it.

use std::io;

use base64::Engine;
use heimdall_core::canonical::py_float_repr;
use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{CharEscape, Formatter};

/// The separators of `json.dumps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Separators {
    /// `(", ", ": ")`, the default.
    Default,
    /// `(",", ":")`.
    Compact,
}

/// `json.dumps(value)` (or with `separators=(",", ":")`): non-ASCII escaped as `\uXXXX`, floats as
/// Python's `repr`. Struct fields keep their order; a `serde_json::Value` map is written in key order,
/// where Python keeps insertion order. A NaN or infinite float is written as `null` (Python writes
/// `NaN`).
pub fn dumps<T: Serialize + ?Sized>(value: &T, separators: Separators) -> Result<String, serde_json::Error> {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PyFormatter { separators });
    value.serialize(&mut ser)?;
    // The formatter only writes ASCII.
    Ok(String::from_utf8(out).unwrap_or_default())
}

struct PyFormatter {
    separators: Separators,
}

impl Formatter for PyFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(py_float_repr(value).as_bytes())
    }

    fn write_f32<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        self.write_f64(writer, f64::from(value))
    }

    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut units = [0u16; 2];
        for ch in fragment.chars() {
            if ch.is_ascii() && ch != '\u{7f}' {
                writer.write_all(&[ch as u8])?;
            } else {
                for unit in ch.encode_utf16(&mut units) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }

    fn write_char_escape<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        escape: CharEscape,
    ) -> io::Result<()> {
        let s: &[u8] = match escape {
            CharEscape::Quote => b"\\\"",
            CharEscape::ReverseSolidus => b"\\\\",
            CharEscape::Solidus => b"/",
            CharEscape::Backspace => b"\\b",
            CharEscape::FormFeed => b"\\f",
            CharEscape::LineFeed => b"\\n",
            CharEscape::CarriageReturn => b"\\r",
            CharEscape::Tab => b"\\t",
            CharEscape::AsciiControl(byte) => return write!(writer, "\\u{byte:04x}"),
        };
        writer.write_all(s)
    }

    fn begin_array_value<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { writer.write_all(self.item_separator()) }
    }

    fn begin_object_key<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { writer.write_all(self.item_separator()) }
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(match self.separators {
            Separators::Default => b": ",
            Separators::Compact => b":",
        })
    }
}

impl PyFormatter {
    fn item_separator(&self) -> &'static [u8] {
        match self.separators {
            Separators::Default => b", ",
            Separators::Compact => b",",
        }
    }
}

/// `json.loads(data)` for bytes: the encoding is detected as Python does (UTF-8 with or without a
/// BOM, UTF-16 and UTF-32 by BOM or by where the zero bytes are), then the text is parsed. `None`
/// where Python raises. Python also reads `NaN`, `Infinity`, numbers too large for a float and lone
/// surrogate escapes, which a `Value` can't hold; those are `None` here.
pub fn loads(data: &[u8]) -> Option<Value> {
    let text = decode_text(data)?;
    serde_json::from_str(&text).ok()
}

/// Bytes to text with the encoding `json.loads` detects; `None` where the bytes are not that encoding.
pub fn decode_text(b: &[u8]) -> Option<String> {
    const BOM_UTF8: &[u8] = &[0xef, 0xbb, 0xbf];
    let starts = |p: &[u8]| b.starts_with(p);
    if starts(&[0x00, 0x00, 0xfe, 0xff]) {
        return utf32(&b[4..], false);
    }
    if starts(&[0xff, 0xfe, 0x00, 0x00]) {
        return utf32(&b[4..], true);
    }
    if starts(&[0xfe, 0xff]) {
        return utf16(&b[2..], false);
    }
    if starts(&[0xff, 0xfe]) {
        return utf16(&b[2..], true);
    }
    if starts(BOM_UTF8) {
        return String::from_utf8(b[3..].to_vec()).ok();
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return if b[1] != 0 { utf16(b, false) } else { utf32(b, false) };
        }
        if b[1] == 0 {
            return if b[2] != 0 || b[3] != 0 { utf16(b, true) } else { utf32(b, true) };
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return utf16(b, false);
        }
        if b[1] == 0 {
            return utf16(b, true);
        }
    }
    String::from_utf8(b.to_vec()).ok()
}

fn utf16(b: &[u8], little: bool) -> Option<String> {
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let units = b.chunks_exact(2).map(|c| {
        let pair = [c[0], c[1]];
        if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) }
    });
    char::decode_utf16(units).collect::<Result<String, _>>().ok()
}

fn utf32(b: &[u8], little: bool) -> Option<String> {
    if !b.len().is_multiple_of(4) {
        return None;
    }
    b.chunks_exact(4)
        .map(|c| {
            let quad = [c[0], c[1], c[2], c[3]];
            char::from_u32(if little { u32::from_le_bytes(quad) } else { u32::from_be_bytes(quad) })
        })
        .collect()
}

/// `base64.urlsafe_b64encode(data).decode()`: URL-safe alphabet, with padding.
pub fn urlsafe_b64encode(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(data)
}

/// `base64.urlsafe_b64decode(data)`, which is lenient the way `binascii.a2b_base64` is outside strict
/// mode: `-` and `_` read as `+` and `/` (and `+` and `/` still read), any other byte outside the
/// alphabet is skipped, enough `=` after two or three characters ends the input, and a stray `=`
/// elsewhere is skipped. `None` where Python raises: a last group of one character, or two or three
/// characters without their padding.
pub fn urlsafe_b64decode(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    let mut quad_pos = 0u8;
    let mut left: u32 = 0;
    let mut pads = 0u8;
    for &byte in data {
        if byte == b'=' {
            if quad_pos >= 2 {
                pads += 1;
                if quad_pos + pads >= 4 {
                    return Some(out);
                }
            }
            continue;
        }
        let Some(v) = sextet(byte) else { continue };
        pads = 0;
        match quad_pos {
            0 => {
                left = v;
                quad_pos = 1;
            }
            1 => {
                out.push(((left << 2) | (v >> 4)) as u8);
                left = v & 0x0f;
                quad_pos = 2;
            }
            2 => {
                out.push(((left << 4) | (v >> 2)) as u8);
                left = v & 0x03;
                quad_pos = 3;
            }
            _ => {
                out.push(((left << 6) | v) as u8);
                left = 0;
                quad_pos = 0;
            }
        }
    }
    if quad_pos == 0 { Some(out) } else { None }
}

fn sextet(byte: u8) -> Option<u32> {
    let v = match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    };
    Some(u32::from(v))
}
