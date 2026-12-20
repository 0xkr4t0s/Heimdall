//! The visible text of a page, read as Python 3.12's `html.parser.HTMLParser` reads it (with
//! `convert_charrefs=True`), and `html.unescape`.
//!
//! The text reader (`text::html_text`) only needs the parser's data, start and end tags and the
//! `alt` attribute, but where a tag, comment or reference ends decides what counts as data, so the
//! scanner follows the reference's `goahead` loop and regular expressions step by step. The
//! regular expressions use look-around, which the `regex` crate lacks; each is written out here as
//! the few lines of matching it does, with the expression above it.

use std::collections::HashMap;
use std::sync::OnceLock;

/// `html.entities.html5`, written by `scripts/rust_parity/evidence_fixtures.py`.
const ENTITIES_JSON: &str = include_str!("../data/html5_entities.json");

fn entities() -> &'static HashMap<String, String> {
    static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(ENTITIES_JSON).unwrap_or_default())
}

/// `html._invalid_charrefs`: numeric references the HTML standard maps elsewhere.
fn invalid_charref(num: u32) -> Option<char> {
    Some(match num {
        0x00 => '\u{fffd}',
        0x0d => '\r',
        0x80 => '\u{20ac}',
        0x81 => '\u{81}',
        0x82 => '\u{201a}',
        0x83 => '\u{0192}',
        0x84 => '\u{201e}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02c6}',
        0x89 => '\u{2030}',
        0x8a => '\u{0160}',
        0x8b => '\u{2039}',
        0x8c => '\u{0152}',
        0x8d => '\u{8d}',
        0x8e => '\u{017d}',
        0x8f => '\u{8f}',
        0x90 => '\u{90}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201c}',
        0x94 => '\u{201d}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02dc}',
        0x99 => '\u{2122}',
        0x9a => '\u{0161}',
        0x9b => '\u{203a}',
        0x9c => '\u{0153}',
        0x9d => '\u{9d}',
        0x9e => '\u{017e}',
        0x9f => '\u{0178}',
        _ => return None,
    })
}

/// `html._invalid_codepoints`: references to these become nothing.
fn invalid_codepoint(num: u32) -> bool {
    matches!(num, 0x1..=0x8 | 0xb | 0xe..=0x1f | 0x7f..=0x9f | 0xfdd0..=0xfdef) || (num & 0xfffe) == 0xfffe
}

/// What a numeric reference stands for (`_replace_charref`, numeric half). `None` for a number
/// beyond `u32`, which Python reads as an integer above U+10FFFF.
fn numeric(num: Option<u32>) -> String {
    let Some(num) = num else { return "\u{fffd}".to_owned() };
    if let Some(c) = invalid_charref(num) {
        return c.to_string();
    }
    if (0xd800..=0xdfff).contains(&num) || num > 0x10ffff {
        return "\u{fffd}".to_owned();
    }
    if invalid_codepoint(num) {
        return String::new();
    }
    char::from_u32(num).map(String::from).unwrap_or_default()
}

/// What a named reference stands for (`_replace_charref`, named half): the name, else its longest
/// known prefix of at least two characters followed by the rest, else the text as it was.
fn named(name: &str) -> String {
    let table = entities();
    if let Some(value) = table.get(name) {
        return value.clone();
    }
    let ends: Vec<usize> = name.char_indices().map(|(i, _)| i).skip(2).collect();
    for &end in ends.iter().rev() {
        if let Some(value) = table.get(&name[..end]) {
            return format!("{value}{}", &name[end..]);
        }
    }
    format!("&{name}")
}

/// `html.unescape`. A reference is matched by
/// `&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\f <&#;]{1,32};?)`.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        match reference(after) {
            Some((len, replacement)) => {
                out.push_str(&replacement);
                rest = &after[len..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The reference after an `&`: how many bytes it takes and what replaces it.
fn reference(after: &str) -> Option<(usize, String)> {
    let bytes = after.as_bytes();
    if bytes.first() == Some(&b'#') {
        let (digits, radix, start) = match bytes.get(1) {
            Some(b) if b.is_ascii_digit() => (count(&bytes[1..], u8::is_ascii_digit), 10, 1),
            Some(b'x' | b'X') => (count(&bytes[2..], u8::is_ascii_hexdigit), 16, 2),
            _ => return None,
        };
        if digits == 0 {
            return None;
        }
        let num = u32::from_str_radix(&after[start..start + digits], radix).ok();
        let mut len = start + digits;
        if bytes.get(len) == Some(&b';') {
            len += 1;
        }
        return Some((len, numeric(num)));
    }
    let mut len = 0;
    for (n, c) in after.chars().enumerate() {
        if n == 32 || matches!(c, '\t' | '\n' | '\u{0c}' | ' ' | '<' | '&' | '#' | ';') {
            break;
        }
        len += c.len_utf8();
    }
    if len == 0 {
        return None;
    }
    if bytes.get(len) == Some(&b';') {
        len += 1;
    }
    Some((len, named(&after[..len])))
}

fn count(bytes: &[u8], pred: fn(&u8) -> bool) -> usize {
    bytes.iter().take_while(|b| pred(b)).count()
}

// --- the parser ----------------------------------------------------------------------------------

/// What the parser reports.
pub trait Handler {
    fn start_tag(&mut self, tag: &str, attrs: &[(String, Option<String>)]);
    fn end_tag(&mut self, tag: &str);
    fn data(&mut self, data: &str);
}

/// `HTMLParser.CDATA_CONTENT_ELEMENTS`: parsed as raw text up to their end tag.
const CDATA_CONTENT: [&str; 6] = ["script", "style", "xmp", "iframe", "noembed", "noframes"];
/// `HTMLParser.RCDATA_CONTENT_ELEMENTS`: raw text in which references are still replaced.
const RCDATA_CONTENT: [&str; 2] = ["textarea", "title"];

/// `HTMLParser().feed(text); close()`.
pub fn parse(text: &str, handler: &mut impl Handler) {
    let mut parser = Parser { raw: text.to_owned(), cdata_elem: None, escapable: true };
    // `feed` parses what it can at once, keeping an unfinished construct; `close` then parses the
    // rest as if the text ended there. An empty feed parses nothing.
    if !text.is_empty() {
        parser.goahead(false, handler);
    }
    parser.goahead(true, handler);
}

struct Parser {
    raw: String,
    cdata_elem: Option<String>,
    escapable: bool,
}

const TAB_LF_CR_FF_SP: [u8; 5] = [b'\t', b'\n', b'\r', 0x0c, b' '];

fn is_ws(b: u8) -> bool {
    TAB_LF_CR_FF_SP.contains(&b)
}

impl Parser {
    fn emit(&self, handler: &mut impl Handler, data: &str) {
        if self.escapable {
            handler.data(&unescape(data));
        } else {
            handler.data(data);
        }
    }

    /// `HTMLParser.goahead(end)`, with `convert_charrefs=True`: the `&` branches of the loop can't
    /// be reached then, since text is cut only at `<` (or, in raw text, at the end tag).
    fn goahead(&mut self, end: bool, handler: &mut impl Handler) {
        let raw = std::mem::take(&mut self.raw);
        let b = raw.as_bytes();
        let n = b.len();
        let mut i = 0;
        while i < n {
            let j;
            if let Some(elem) = &self.cdata_elem {
                match find_cdata_end(&raw, i, elem) {
                    Some(at) => j = at,
                    None => break,
                }
            } else {
                match raw[i..].find('<') {
                    Some(at) => j = i + at,
                    None => {
                        // A reference cut in half at the end may be completed by the next feed.
                        // `max(i, n - 34)`, counted in characters as Python counts.
                        let from = i.max(raw.char_indices().rev().nth(33).map_or(0, |(at, _)| at));
                        if let Some(amp) = raw[from..].rfind('&') {
                            let amp = from + amp;
                            if !raw[amp..].bytes().any(|c| is_ws(c) || c == b';') {
                                break;
                            }
                        }
                        j = n;
                    }
                }
            }
            if i < j {
                self.emit(handler, &raw[i..j]);
            }
            i = j;
            if i == n {
                break;
            }
            // Here raw[i] is '<'.
            let k: isize = if starttagopen(b, i) {
                self.parse_starttag(&raw, i, handler)
            } else if raw[i..].starts_with("</") {
                self.parse_endtag(&raw, i, handler)
            } else if raw[i..].starts_with("<!--") {
                parse_comment(&raw, i)
            } else if raw[i..].starts_with("<?") {
                raw[i + 2..].find('>').map_or(-1, |p| (i + 2 + p + 1) as isize)
            } else if raw[i..].starts_with("<!") {
                parse_html_declaration(&raw, i)
            } else if i + 1 < n || end {
                handler.data("<");
                (i + 1) as isize
            } else {
                break;
            };
            if k < 0 {
                if !end {
                    break;
                }
                // At the end of the text an unfinished construct is dropped, except a lone `</`.
                if !starttagopen(b, i) && raw[i..].starts_with("</") && i + 2 == n {
                    handler.data("</");
                }
                i = n;
            } else {
                i = k as usize;
            }
        }
        if end && i < n {
            self.emit(handler, &raw[i..n]);
            i = n;
        }
        self.raw = raw[i..].to_owned();
    }

    fn parse_starttag(&mut self, raw: &str, i: usize, handler: &mut impl Handler) -> isize {
        let b = raw.as_bytes();
        let endpos = locatetagend(b, i + 1);
        if b[endpos - 1] != b'>' {
            return -1;
        }
        let (name_end, mut k) = tagfind_tolerant(b, i + 1);
        let tag = raw[i + 1..name_end].to_lowercase();
        let mut attrs: Vec<(String, Option<String>)> = Vec::new();
        while k < endpos {
            let Some(m) = attrfind_tolerant(b, k) else { break };
            let name = &raw[m.name.0..m.name.1];
            let value = match m.value {
                None => None,
                Some((s, e)) => {
                    let mut v = &raw[s..e];
                    let quoted = v.len() >= 2
                        && ((v.starts_with('\'') && v.ends_with('\''))
                            || (v.starts_with('"') && v.ends_with('"')));
                    if quoted {
                        v = &v[1..v.len() - 1];
                    }
                    Some(if v.is_empty() { String::new() } else { unescape(v) })
                }
            };
            attrs.push((name.to_lowercase(), value));
            k = m.end;
        }
        let rest = crate::pystr::strip(&raw[k..endpos]);
        if rest != ">" && rest != "/>" {
            handler.data(&raw[i..endpos]);
            return endpos as isize;
        }
        if rest.ends_with("/>") {
            handler.start_tag(&tag, &attrs);
            handler.end_tag(&tag);
        } else {
            handler.start_tag(&tag, &attrs);
            if CDATA_CONTENT.contains(&tag.as_str()) || tag == "plaintext" {
                self.cdata_elem = Some(tag);
                self.escapable = false;
            } else if RCDATA_CONTENT.contains(&tag.as_str()) {
                self.cdata_elem = Some(tag);
                self.escapable = true;
            }
        }
        endpos as isize
    }

    fn parse_endtag(&mut self, raw: &str, i: usize, handler: &mut impl Handler) -> isize {
        let b = raw.as_bytes();
        if !raw[i + 2..].contains('>') {
            return -1;
        }
        if !b.get(i + 2).is_some_and(u8::is_ascii_alphabetic) {
            if b.get(i + 2) == Some(&b'>') {
                return (i + 3) as isize;
            }
            return raw[i + 2..].find('>').map_or(-1, |p| (i + 2 + p + 1) as isize);
        }
        let j = locatetagend(b, i + 2);
        if b[j - 1] != b'>' {
            return -1;
        }
        let (name_end, _) = tagfind_tolerant(b, i + 2);
        let tag = raw[i + 2..name_end].to_lowercase();
        handler.end_tag(&tag);
        self.cdata_elem = None;
        self.escapable = true;
        j as isize
    }
}

/// `<[a-zA-Z]` at `i`.
fn starttagopen(b: &[u8], i: usize) -> bool {
    b.get(i) == Some(&b'<') && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
}

/// The raw-text end: `</elem(?=[\t\n\r\f />])`, ASCII case ignored (`plaintext`: `\Z`, the end).
fn find_cdata_end(raw: &str, from: usize, elem: &str) -> Option<usize> {
    if elem == "plaintext" {
        return Some(raw.len());
    }
    let b = raw.as_bytes();
    let e = elem.as_bytes();
    let mut p = from;
    while let Some(at) = raw[p..].find("</") {
        let s = p + at;
        let name = s + 2;
        let after = name + e.len();
        if after < b.len()
            && b[name..after].eq_ignore_ascii_case(e)
            && (is_ws(b[after]) || matches!(b[after], b'/' | b'>'))
        {
            return Some(s);
        }
        p = s + 1;
    }
    None
}

/// The tag-name and attribute-name stop sets, as bytes (every one is ASCII, so scanning UTF-8
/// bytes stops at the same characters).
fn not_in(b: u8, set: &[u8]) -> bool {
    !set.contains(&b)
}

const NAME_STOP: &[u8] = b"\t\n\r\x0c />";
const ATTR_STOP: &[u8] = b"\t\n\r\x0c /=>";
const LOOKBEHIND: &[u8] = b"'\"\t\n\r\x0c /";

/// `([a-zA-Z][^\t\n\r\f />]*)(?:[\t\n\r\f ]|/(?!>))*` at `i` (`i` is at a letter): where the name
/// ends and where the match ends.
fn tagfind_tolerant(b: &[u8], i: usize) -> (usize, usize) {
    let mut p = i + 1;
    while p < b.len() && not_in(b[p], NAME_STOP) {
        p += 1;
    }
    let name_end = p;
    (name_end, skip_space_or_lone_slash(b, p))
}

/// `(?:[\t\n\r\f ]|/(?!>))*`.
fn skip_space_or_lone_slash(b: &[u8], mut p: usize) -> usize {
    while p < b.len() && (is_ws(b[p]) || (b[p] == b'/' && b.get(p + 1) != Some(&b'>'))) {
        p += 1;
    }
    p
}

struct AttrMatch {
    name: (usize, usize),
    value: Option<(usize, usize)>,
    end: usize,
}

/// The attribute name at `p`: `(?<=['"\t\n\r\f /])[^\t\n\r\f />][^\t\n\r\f /=>]*`.
fn attr_name(b: &[u8], p: usize) -> Option<usize> {
    if p == 0 || !LOOKBEHIND.contains(&b[p - 1]) || p >= b.len() || !not_in(b[p], NAME_STOP) {
        return None;
    }
    let mut q = p + 1;
    while q < b.len() && not_in(b[q], ATTR_STOP) {
        q += 1;
    }
    Some(q)
}

/// The value part after a name ending at `p`:
/// `[\t\n\r\f ]*=[\t\n\r\f ]*('[^']*'|"[^"]*"|(?!['"])[^>\t\n\r\f ]*)`: the value's span and the
/// end, or `None` when it doesn't match.
fn attr_value(b: &[u8], p: usize) -> Option<((usize, usize), usize)> {
    let mut q = p;
    while q < b.len() && is_ws(b[q]) {
        q += 1;
    }
    if b.get(q) != Some(&b'=') {
        return None;
    }
    q += 1;
    let after_eq = q;
    while q < b.len() && is_ws(b[q]) {
        q += 1;
    }
    let start = q;
    match b.get(q) {
        Some(&quote @ (b'\'' | b'"')) => match b[q + 1..].iter().position(|&c| c == quote) {
            Some(close) => {
                let end = q + 1 + close + 1;
                Some(((start, end), end))
            }
            // An unclosed quote: the expression gives back one space after `=` and takes the empty
            // bare value there.
            None if q > after_eq => Some(((q - 1, q - 1), q - 1)),
            None => None,
        },
        _ => {
            while q < b.len() && b[q] != b'>' && !is_ws(b[q]) {
                q += 1;
            }
            Some(((start, q), q))
        }
    }
}

/// `attrfind_tolerant` at `k`: name, then the optional value part, then
/// `(?:[\t\n\r\f ]|/(?!>))*`.
fn attrfind_tolerant(b: &[u8], k: usize) -> Option<AttrMatch> {
    let name_end = attr_name(b, k)?;
    let (value, after) = match attr_value(b, name_end) {
        Some((span, end)) => (Some(span), end),
        None => (None, name_end),
    };
    Some(AttrMatch { name: (k, name_end), value, end: skip_space_or_lone_slash(b, after) })
}

/// `locatetagend` at `i` (at a letter): the tag name, `[\t\n\r\f /]*`, then attributes each
/// followed by `[\t\n\r\f /]*`, then an optional `>`. Returns where the match ends.
fn locatetagend(b: &[u8], i: usize) -> usize {
    let mut p = i + 1;
    while p < b.len() && not_in(b[p], NAME_STOP) {
        p += 1;
    }
    p = skip_space_or_slash(b, p);
    while let Some(name_end) = attr_name(b, p) {
        let after = attr_value(b, name_end).map_or(name_end, |(_, end)| end);
        p = skip_space_or_slash(b, after);
    }
    if b.get(p) == Some(&b'>') { p + 1 } else { p }
}

/// `[\t\n\r\f /]*`.
fn skip_space_or_slash(b: &[u8], mut p: usize) -> usize {
    while p < b.len() && (is_ws(b[p]) || b[p] == b'/') {
        p += 1;
    }
    p
}

/// `parse_comment`: `--!?>` searched from `i + 4`, else `-?>` right there.
fn parse_comment(raw: &str, i: usize) -> isize {
    let from = i + 4;
    let b = raw.as_bytes();
    let mut p = from;
    while let Some(at) = raw[p..].find("--") {
        let s = p + at;
        if b.get(s + 2) == Some(&b'>') {
            return (s + 3) as isize;
        }
        if b.get(s + 2) == Some(&b'!') && b.get(s + 3) == Some(&b'>') {
            return (s + 4) as isize;
        }
        p = s + 1;
    }
    if b.get(from) == Some(&b'>') {
        return (from + 1) as isize;
    }
    if b.get(from) == Some(&b'-') && b.get(from + 1) == Some(&b'>') {
        return (from + 2) as isize;
    }
    -1
}

/// `parse_html_declaration` (comments are handled before it is called).
fn parse_html_declaration(raw: &str, i: usize) -> isize {
    let find_from = |from: usize, pat: &str| raw.get(from..).and_then(|r| r.find(pat)).map(|p| from + p);
    if raw[i..].starts_with("<![CDATA[") {
        return find_from(i + 9, "]]>").map_or(-1, |j| (j + 3) as isize);
    }
    if raw.get(i..i + 9).is_some_and(|s| s.eq_ignore_ascii_case("<!doctype")) {
        return find_from(i + 9, ">").map_or(-1, |g| (g + 1) as isize);
    }
    if raw[i..].starts_with("<![") {
        return find_from(i + 3, ">").map_or(-1, |j| (j + 1) as isize);
    }
    find_from(i + 2, ">").map_or(-1, |p| (p + 1) as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_follows_the_html_standard() {
        assert_eq!(
            unescape("&amp; &lt &notit; &notin; &#65;&#x42;&#0;&#128;&#x110000;&#1;"),
            "& < ¬it; ∉ AB\u{fffd}€\u{fffd}"
        );
        assert_eq!(unescape("&#; & &;"), "&#; & &;");
        assert_eq!(unescape("&#99999999999999999999;"), "\u{fffd}");
    }
}
