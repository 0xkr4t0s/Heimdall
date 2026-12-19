//! Pure parts of media_ocr (04 §3 rule 2): Tesseract arguments, its TSV output → lines of text.
//! Port of `backend/heimdall/adapters/media_ocr/parse.py`, with Python's text and number rules
//! where the reference leans on them (`str.splitlines`, `int()`, `float()`, `str.isalnum`, the
//! compensated `sum()` of Python 3.12 and `round`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use heimdall_adapter_sdk::{pyfloat, pystr};
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

/// `LANGS`: Tesseract language codes joined by `+`.
pub const LANGS_PATTERN: &str = r"^[A-Za-z_]+(\+[A-Za-z_]+)*$";

/// Tesseract marks right-to-left runs with bidi controls in its output; they only get in the way
/// of search.
const BIDI: [char; 11] = [
    '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

/// One line of text Tesseract read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    /// Mean of its words, 0-100, rounded to one decimal.
    pub confidence: f64,
    /// Left, top, width, height in the source image's pixels.
    #[serde(rename = "box")]
    pub bbox: (i64, i64, i64, i64),
}

/// A word row (level 5) of Tesseract's TSV.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub block: i64,
    pub par: i64,
    pub line: i64,
    pub left: i64,
    pub top: i64,
    pub width: i64,
    pub height: i64,
    pub conf: f64,
    pub text: String,
}

/// `tesseract_argv`: writes `<out_base>.tsv` (words with boxes and confidences).
pub fn tesseract_argv(
    tesseract: &str,
    image: &str,
    out_base: &str,
    languages: &str,
    psm: i64,
) -> Vec<String> {
    [tesseract, image, out_base, "-l", languages, "--psm", &psm.to_string(), "tsv"]
        .map(str::to_owned)
        .to_vec()
}

/// `LANGS.match(text)` as Python's `re` matches: `$` also matches before a final `\n`.
pub fn langs_match(text: &str) -> bool {
    static PY_LANGS: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(r"^[A-Za-z_]+(\+[A-Za-z_]+)*\n?\z").unwrap()
    });
    PY_LANGS.is_match(text)
}

/// `split_languages`: the codes, or the reference's `ValueError` message.
pub fn split_languages(languages: &str) -> Result<Vec<String>, String> {
    if !langs_match(languages) {
        return Err(format!("languages look like eng+rus+ara, not {}", pystr::repr(languages)));
    }
    Ok(languages.split('+').map(str::to_owned).collect())
}

/// `parse_languages`: `tesseract --list-langs` prints a header line, then one code per line.
pub fn parse_languages(listing: &str) -> BTreeSet<String> {
    splitlines(listing)
        .into_iter()
        .skip(1)
        .map(pystr::strip)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `parse_tsv`: the word rows (level 5) of Tesseract's TSV, in reading order.
pub fn parse_tsv(tsv: &str) -> Vec<Word> {
    let mut words = Vec::new();
    for row in splitlines(tsv).into_iter().skip(1) {
        let cols: Vec<&str> = row.split('\t').collect();
        if cols.len() != 12 || cols[0] != "5" {
            continue;
        }
        let cleaned: String = cols[11].chars().filter(|c| !BIDI.contains(c)).collect();
        let text = pystr::strip(&cleaned);
        if text.is_empty() {
            continue;
        }
        let nums: Option<Vec<i64>> = cols[2..5].iter().chain(&cols[6..10]).map(|c| py_int(c)).collect();
        let (Some(nums), Some(conf)) = (nums, py_float(cols[10])) else {
            continue;
        };
        if conf < 0.0 {
            continue;
        }
        let [block, par, line, left, top, width, height] = nums[..] else { continue };
        words.push(Word { block, par, line, left, top, width, height, conf, text: text.to_owned() });
    }
    words
}

/// `lines_of`: words grouped into Tesseract's lines. A line is kept when its mean confidence
/// reaches `min_confidence` and it has a letter or digit (textures read as text come out as
/// low-confidence punctuation). Boxes are divided by `scale` (the factor the image was enlarged by).
pub fn lines_of(words: &[Word], scale: f64, min_confidence: f64) -> Vec<OcrLine> {
    // Groups in the order their first word came (a dict keeps insertion order).
    let mut order: Vec<(i64, i64, i64)> = Vec::new();
    let mut groups: BTreeMap<(i64, i64, i64), Vec<&Word>> = BTreeMap::new();
    for w in words {
        let key = (w.block, w.par, w.line);
        groups
            .entry(key)
            .or_insert_with(|| {
                order.push(key);
                Vec::new()
            })
            .push(w);
    }
    let mut out = Vec::new();
    for key in order {
        let group = &groups[&key];
        let text = group.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        let conf = py_sum(group.iter().map(|w| w.conf)) / group.len() as f64;
        if conf < min_confidence || !text.chars().any(is_alnum) {
            continue;
        }
        let left = group.iter().map(|w| w.left).min().unwrap_or(0);
        let top = group.iter().map(|w| w.top).min().unwrap_or(0);
        let right = group.iter().map(|w| w.left + w.width).max().unwrap_or(0);
        let bottom = group.iter().map(|w| w.top + w.height).max().unwrap_or(0);
        let div = |v: i64| (v as f64 / scale).round_ties_even() as i64;
        out.push(OcrLine {
            text,
            confidence: round1(conf),
            bbox: (div(left), div(top), div(right - left), div(bottom - top)),
        });
    }
    out
}

/// `text_of`: the lines, one per line.
pub fn text_of(lines: &[OcrLine]) -> String {
    lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n")
}

/// `scale_for`: how much to enlarge a small image (e.g. a 320 px keyframe) so Tesseract sees
/// letters big enough.
pub fn scale_for(width: i64, height: i64, min_side: i64, max_scale: i64) -> i64 {
    let short = width.min(height);
    if short <= 0 || short >= min_side {
        return 1;
    }
    // `-(-min_side // short)`: the quotient rounded up (both are positive here).
    let up = (min_side + short - 1) / short;
    1.max(max_scale.min(up))
}

/// The mean confidence of lines (`round(sum(...) / len(lines), 1)`), None for no lines.
pub fn mean_confidence(lines: &[OcrLine]) -> Option<f64> {
    if lines.is_empty() {
        return None;
    }
    Some(round1(py_sum(lines.iter().map(|line| line.confidence)) / lines.len() as f64))
}

// ---------- Python's rules ----------

/// `str.splitlines()`: splits at `\n`, `\r`, `\r\n`, `\v`, `\f`, `\x1c`–`\x1e`, `\x85`, U+2028 and
/// U+2029; no empty last item for a trailing break.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let breaks = matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if !breaks {
            continue;
        }
        lines.push(&text[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
            chars.next();
            end += 1;
        }
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `int(text)`: whitespace around, a sign, Unicode decimal digits, single underscores between
/// digits. None where Python raises `ValueError` (and beyond an i64).
pub fn py_int(text: &str) -> Option<i64> {
    let text = pystr::strip(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut value: i64 = 0;
    let mut previous_digit = false;
    let mut any = false;
    let mut chars = digits.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if !previous_digit || !chars.peek().is_some_and(|n| pystr::digit_value(*n).is_some()) {
                return None;
            }
            previous_digit = false;
            continue;
        }
        let d = pystr::digit_value(c)?;
        value = value.checked_mul(10)?.checked_add(i64::from(d))?;
        previous_digit = true;
        any = true;
    }
    if !any {
        return None;
    }
    Some(if negative { -value } else { value })
}

/// `float(text)`: as [`pyfloat::parse`], with Unicode decimal digits read as their ASCII digit
/// (Python's `float()` takes them too).
pub fn py_float(text: &str) -> Option<f64> {
    let ascii: String = text
        .chars()
        .map(|c| match pystr::digit_value(c) {
            Some(d) if !c.is_ascii_digit() => char::from_digit(d, 10).unwrap_or(c),
            _ => c,
        })
        .collect();
    pyfloat::parse(&ascii)
}

/// `str.isalnum()` for one character: a letter (`L*`) or a number (`N*`).
pub fn is_alnum(c: char) -> bool {
    matches!(c.general_category_group(), GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number)
}

/// `sum()` of floats in Python 3.12: Neumaier's compensated sum, the compensation added at the end
/// when it is finite and not zero.
pub fn py_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut total = 0.0_f64;
    let mut c = 0.0_f64;
    for x in values {
        let t = total + x;
        if total.abs() >= x.abs() {
            c += (total - t) + x;
        } else {
            c += (x - t) + total;
        }
        total = t;
    }
    if c != 0.0 && c.is_finite() {
        total += c;
    }
    total
}

/// `round(value, 1)`: the nearest one-decimal number to the float's exact value, ties to even.
pub fn round1(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    // Rust formats with the float's exact decimal expansion, ties to even, as CPython's dtoa rounds.
    format!("{value:.1}").parse().unwrap_or(value)
}
