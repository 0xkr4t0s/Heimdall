//! Pure helpers (04 §3 rule 2): viewer addresses in and out, capture dates, and the geometry of a
//! walk. No browser, no network. Port of `geo_streetview/parse.py`.
//!
//! The reference's regular expressions run on Python's `re`; here they are written so they match
//! the same text: `\d`, `\w` and `\s` are Python 3.12's sets (see [`crate::pyunicode`]), and the
//! case-insensitive pattern carries the extra letters `re.IGNORECASE` lets `i` match.

use std::sync::LazyLock;

use heimdall_adapter_sdk::AdapterError;
use regex::Regex;

use crate::Source;
use crate::pyunicode::{DECIMAL_ZEROS, WORD_RANGES};

pub const EARTH_RADIUS_M: f64 = 6_371_008.8;
const MONTHS: [&str; 12] =
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Python's `\s` for `str` patterns (`str.isspace`).
const PY_SPACE: &str = r"[\t\n\x0B\x0C\r\x1C-\x1F \x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}]";

/// Python's `\d` for `str` patterns (`str.isdecimal`), as a class body.
static PY_DIGIT: LazyLock<String> = LazyLock::new(|| {
    let mut class = String::from("[");
    for zero in DECIMAL_ZEROS {
        class.push_str(&format!("\\x{{{zero:X}}}-\\x{{{:X}}}", zero + 9));
    }
    class.push(']');
    class
});

#[allow(clippy::expect_used)] // constant patterns; the unit tests compile them
fn pattern(text: &str) -> Regex {
    Regex::new(&text.replace("\\s", PY_SPACE).replace("\\d", &PY_DIGIT)).expect("a valid pattern")
}

// `(?:image capture|street view|captured)\s*[:\-\u2013]?\s*(?:on\s+)?([A-Za-z]{3,9})\.?\s+(\d{4})`
// with re.I: Python's `i` also matches U+0130 and U+0131, which `regex`'s case folding doesn't.
static CAPTURE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)(?:[i\x{130}\x{131}]mage capture|street v[i\x{130}\x{131}]ew|captured)\s*[:\-\x{2013}]?\s*(?:on\s+)?([A-Za-z\x{130}\x{131}]{3,9})\.?\s+(\d{4})",
    )
});
// `\b([A-Za-z]{3,9})\.?\s+((?:19|20)\d{2})\b` without the `\b`s, which `month_year` checks by
// Python's `\w`. Anchored: it is tried at each position as Python's search does.
static MONTH_YEAR: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A([A-Za-z]{3,9})\.?\s+((?:19|20)\d{2})"));
static GOOGLE_AT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"/maps/(?:[^@?]*/)?@(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?),([^/?#]*)"));
static GOOGLE_PANO: LazyLock<Regex> = LazyLock::new(|| pattern(r"!1s([^!/?#]+)"));
static GOOGLE_KIND: LazyLock<Regex> = LazyLock::new(|| pattern(r"!2e(\d+)"));
// `^(-?\d+(?:\.\d+)?)([a-z])$` with `re.match`: Python's `$` also matches before a final newline.
static NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A(-?\d+(?:\.\d+)?)([a-z])\n?\z"));

/// The value of a Python decimal digit (`\d`), None for anything else.
pub fn decimal_value(c: char) -> Option<u32> {
    let code = u32::from(c);
    let i = DECIMAL_ZEROS.partition_point(|zero| *zero <= code);
    let zero = DECIMAL_ZEROS.get(i.checked_sub(1)?)?;
    (code - zero < 10).then(|| code - zero)
}

/// Python's `\w`: `str.isalnum()` or `_`.
pub fn is_word(c: char) -> bool {
    let code = u32::from(c);
    let i = WORD_RANGES.partition_point(|(start, _)| *start <= code);
    i.checked_sub(1).and_then(|j| WORD_RANGES.get(j)).is_some_and(|(_, end)| code <= *end)
}

/// Decimal digits of any script as ASCII, as `int()` and `float()` read them.
fn ascii_digits(text: &str) -> String {
    text.chars()
        .map(|c| match decimal_value(c) {
            Some(d) if !c.is_ascii() => char::from_digit(d, 10).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// `float(text)` of what the number patterns matched (`-?\d+(?:\.\d+)?`).
fn py_float(text: &str) -> f64 {
    ascii_digits(text).parse().unwrap_or(f64::NAN)
}

/// Python's `a % b` on floats: the result takes the sign of `b`.
pub fn py_mod(a: f64, b: f64) -> f64 {
    let m = a % b;
    if m != 0.0 { if (b < 0.0) != (m < 0.0) { m + b } else { m } } else { 0.0_f64.copysign(b) }
}

/// Python's `round(x, ndigits)`: correctly rounded, ties to even on the exact value.
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}

/// `urllib.parse.unquote`: `%XX` decoded as UTF-8 with replacement, one ASCII run at a time;
/// anything else kept.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let split = rest.find(|c: char| c.is_ascii() != rest.starts_with(|f: char| f.is_ascii()));
        let (run, tail) = rest.split_at(split.unwrap_or(rest.len()));
        if run.is_ascii() {
            let bytes = run.as_bytes();
            let mut decoded = Vec::with_capacity(bytes.len());
            let mut i = 0;
            while i < bytes.len() {
                let hex = |b: u8| char::from(b).to_digit(16);
                if bytes[i] == b'%'
                    && let (Some(h), Some(l)) =
                        (bytes.get(i + 1).and_then(|b| hex(*b)), bytes.get(i + 2).and_then(|b| hex(*b)))
                {
                    #[allow(clippy::cast_possible_truncation)] // two hex digits
                    decoded.push((h * 16 + l) as u8);
                    i += 3;
                } else {
                    decoded.push(bytes[i]);
                    i += 1;
                }
            }
            out.push_str(&String::from_utf8_lossy(&decoded));
        } else {
            out.push_str(run);
        }
        rest = tail;
    }
    out
}

/// What a viewer's address says it is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    /// A panorama, with its id, its own position and the camera.
    Pano,
    /// The viewer has settled without a panorama (its street view without an id, or the plain map).
    None,
    /// Not settled yet, or another page.
    Other,
}

impl ViewKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ViewKind::Pano => "pano",
            ViewKind::None => "none",
            ViewKind::Other => "other",
        }
    }
}

/// `ViewState`.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    pub kind: ViewKind,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub heading: Option<f64>,
    pub pitch: Option<f64>,
    pub fov: Option<f64>,
    pub pano_id: Option<String>,
    /// A visitor's photo sphere, not the viewer's own coverage.
    pub contributed: bool,
}

impl ViewState {
    pub const OTHER: ViewState = ViewState {
        kind: ViewKind::Other,
        lat: None,
        lon: None,
        heading: None,
        pitch: None,
        fov: None,
        pano_id: None,
        contributed: false,
    };

    fn none_at(lat: f64, lon: f64) -> Self {
        ViewState { kind: ViewKind::None, lat: Some(lat), lon: Some(lon), ..Self::OTHER }
    }
}

/// Google Maps: an `a` field marks street view (`y` field of view, `h` heading, `t` tilt, 90 =
/// level); `!1s` in the data part carries the panorama's id and `!2e` who made it (0 = Google's own).
/// Street view without an id means there is no panorama at the position; `z` or `m` is the plain map.
pub fn google_state(url: &str) -> ViewState {
    let Some(at) = GOOGLE_AT.captures(url) else {
        return ViewState::OTHER;
    };
    let group = |i: usize| at.get(i).map_or("", |m| m.as_str());
    let (lat, lon) = (py_float(group(1)), py_float(group(2)));
    // A dict: a later token with the same letter replaces the value, keeping its place.
    let mut fields: Vec<(String, f64)> = Vec::new();
    for token in group(3).split(',') {
        if let Some(number) = NUMBER.captures(token) {
            let key = number.get(2).map_or("", |m| m.as_str()).to_owned();
            let value = py_float(number.get(1).map_or("", |m| m.as_str()));
            match fields.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => fields.push((key, value)),
            }
        }
    }
    let field = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| *v);
    if field("a").is_none() {
        return if field("z").is_some() || field("m").is_some() {
            ViewState::none_at(lat, lon)
        } else {
            ViewState::OTHER
        };
    }
    let data = url.split_once("/data=").map_or("", |(_, d)| d);
    let Some(pano) = GOOGLE_PANO.captures(data) else {
        return ViewState::none_at(lat, lon);
    };
    let made_by = GOOGLE_KIND.captures(data).and_then(|c| c.get(1)).map(|m| m.as_str());
    ViewState {
        kind: ViewKind::Pano,
        lat: Some(lat),
        lon: Some(lon),
        heading: Some(py_mod(field("h").unwrap_or(0.0), 360.0)),
        pitch: Some(field("t").unwrap_or(90.0) - 90.0),
        fov: field("y"),
        pano_id: Some(unquote(pano.get(1).map_or("", |m| m.as_str()))),
        contributed: made_by.is_some_and(|kind| kind != "0"),
    }
}

/// The address reader of a source (`STATE_READERS`).
pub fn read_state(source: Source, url: &str) -> ViewState {
    match source {
        Source::Google => google_state(url),
    }
}

/// `PANO_ID.fullmatch`: a plain token of 8 to 128 characters.
pub fn is_pano_id(text: &str) -> bool {
    (8..=128).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The viewer address for a camera: formatted numbers, plus (for a sweep) the id of a panorama
/// the viewer itself named. An id that isn't a plain token is refused (`ValueError`).
pub fn view_url(
    template: &str,
    camera: (f64, f64, f64, f64),
    fov: f64,
    pano_id: Option<&str>,
) -> Result<String, AdapterError> {
    if let Some(id) = pano_id
        && !is_pano_id(id)
    {
        return Err(AdapterError::invalid_input("not a panorama id"));
    }
    let (lat, lon, heading, pitch) = camera;
    let values = [
        ("lat", format!("{lat:.7}")),
        ("lon", format!("{lon:.7}")),
        ("heading", format!("{heading:.2}")),
        ("pitch", format!("{pitch:.2}")),
        ("fov", format!("{fov:.1}")),
        ("pano_id", pano_id.unwrap_or("None").to_owned()),
    ];
    format_template(template, &values)
}

/// `str.format` with keyword fields only (`{name}`, `{{`, `}}`), as the templates use it.
fn format_template(template: &str, values: &[(&str, String)]) -> Result<String, AdapterError> {
    let bad = |m: &str| AdapterError::not_configured(format!("selectors: bad viewer address template: {m}"));
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => return Err(bad("unclosed '{'")),
                    }
                }
                let value = values.iter().find(|(k, _)| *k == name).ok_or_else(|| bad(&name))?;
                out.push_str(&value.1);
            }
            '}' => return Err(bad("single '}'")),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Zoom 1 is a 90° wide view; each doubling halves the width of what is seen. Viewers take 10 to 100°.
pub fn fov_for_zoom(zoom: f64) -> f64 {
    let fov = (2.0 * (1.0 / zoom).atan()).to_degrees();
    py_min(100.0, py_max(10.0, fov))
}

/// Python's `min(a, b)`: `a` unless `b` is smaller.
fn py_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// Python's `max(a, b)`: `a` unless `b` is larger.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

fn month_of(name: &str) -> Option<usize> {
    let first: String = name.chars().take(3).collect();
    if !first.is_ascii() {
        return None; // no month name holds a letter that lowercases from outside ASCII
    }
    let first = first.to_ascii_lowercase();
    MONTHS.iter().position(|m| *m == first).map(|i| i + 1)
}

fn year_of(digits: &str) -> String {
    let ascii = ascii_digits(digits);
    let year: u64 = ascii.parse().unwrap_or(0);
    format!("{year:04}")
}

/// "Image capture: May 2019" → "2019-05". A bare "May 2019" counts only when no labelled date is
/// there and `labelled_only` is off (use it on for a whole page's text). None when there is no date.
pub fn capture_date(text: Option<&str>, labelled_only: bool) -> Option<String> {
    let text = text.filter(|t| !t.is_empty())?;
    for found in CAPTURE.captures_iter(text) {
        let (Some(name), Some(year)) = (found.get(1), found.get(2)) else { continue };
        if let Some(month) = month_of(name.as_str()) {
            return Some(format!("{}-{month:02}", year_of(year.as_str())));
        }
    }
    if labelled_only {
        return None;
    }
    month_year(text)
}

/// `_MONTH_YEAR.finditer`, with `\b` as Python's.
fn month_year(text: &str) -> Option<String> {
    let word_before = |i: usize| text[..i].chars().next_back().is_some_and(is_word);
    let word_at = |i: usize| text[i..].chars().next().is_some_and(is_word);
    let mut i = 0;
    while i <= text.len() {
        // `\b` at the start, then the pattern, then `\b` after its last digit (a word character).
        if word_before(i) != word_at(i)
            && let Some(found) = MONTH_YEAR.captures(&text[i..])
            && let (Some(all), Some(name), Some(year)) = (found.get(0), found.get(1), found.get(2))
            && !word_at(i + all.end())
        {
            if let Some(month) = month_of(name.as_str()) {
                return Some(format!("{}-{month:02}", year_of(year.as_str())));
            }
            i += all.end();
            continue;
        }
        match text[i..].chars().next() {
            Some(c) => i += c.len_utf8(),
            None => break,
        }
    }
    None
}

/// Python's `x ** 2`: libm's `pow`, which is not always `x * x` (glibc's `pow` is within 0.52 ulp,
/// not correctly rounded). `black_box` keeps LLVM from turning `pow(x, 2.0)` into `x * x`.
fn py_square(x: f64) -> f64 {
    x.powf(std::hint::black_box(2.0))
}

/// Great-circle distance in metres.
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let a = py_square(((p2 - p1) / 2.0).sin())
        + p1.cos() * p2.cos() * py_square(((lon2 - lon1).to_radians() / 2.0).sin());
    2.0 * EARTH_RADIUS_M * py_min(1.0, a.sqrt()).asin()
}

/// Compass bearing from the first point to the second, 0 to 360.
pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2, dl) = (lat1.to_radians(), lat2.to_radians(), (lon2 - lon1).to_radians());
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    py_mod(y.atan2(x).to_degrees(), 360.0)
}

/// The point `metres` from (lat, lon) along `bearing`.
pub fn destination(lat: f64, lon: f64, bearing: f64, metres: f64) -> (f64, f64) {
    let (d, b, p1) = (metres / EARTH_RADIUS_M, bearing.to_radians(), lat.to_radians());
    let p2 = (p1.sin() * d.cos() + p1.cos() * d.sin() * b.cos()).asin();
    let l2 = lon.to_radians() + (b.sin() * d.sin() * p1.cos()).atan2(d.cos() - p1.sin() * p2.sin());
    (p2.to_degrees(), py_mod(l2.to_degrees() + 540.0, 360.0) - 180.0)
}

/// The smaller angle between two bearings, 0 to 180.
pub fn turn_deg(a: f64, b: f64) -> f64 {
    (py_mod(a - b + 180.0, 360.0) - 180.0).abs()
}

/// `count` headings spread evenly around the full circle, starting at `heading`.
pub fn sweep_headings(heading: f64, count: i64) -> Vec<f64> {
    #[allow(clippy::cast_precision_loss)] // 1 to 8
    (0..count).map(|i| py_mod(heading + (i * 360) as f64 / count as f64, 360.0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_patterns_compile_and_the_tables_read() {
        for re in [&*CAPTURE, &*MONTH_YEAR, &*GOOGLE_AT, &*GOOGLE_PANO, &*GOOGLE_KIND, &*NUMBER] {
            assert!(!re.as_str().is_empty());
        }
        assert_eq!(decimal_value('7'), Some(7));
        assert_eq!(decimal_value('\u{0663}'), Some(3));
        assert_eq!(decimal_value('x'), None);
        assert!(is_word('_') && is_word('é') && !is_word('-') && !is_word(' '));
    }
}
