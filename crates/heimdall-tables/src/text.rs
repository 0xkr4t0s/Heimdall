//! Text files: the encoding, the separator, and records with the line each starts on. The parser is
//! this crate's own because that line is the provenance of every value, and because real exports
//! break the quoting rules in ways that must cost one cell, not the rest of the file.

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

use crate::error::{Result, TableError};
use crate::table::MAX_COLUMNS;

/// What a separator is looked for among, the least likely to stand inside a value first.
const SEPARATORS: [char; 4] = ['\t', ';', '|', ','];
/// Text looked at to find the separator.
const SAMPLE_BYTES: usize = 256 * 1024;
const SAMPLE_RECORDS: usize = 200;
/// Text beyond ASCII looked at to find the encoding.
const DETECT_BYTES: usize = 1024 * 1024;

/// A text file as characters, its lines ended by `\n` alone or `\r\n`.
pub struct Text {
    pub text: String,
    pub encoding: &'static str,
    /// Characters that aren't of the encoding, now U+FFFD.
    pub unreadable: usize,
}

/// The bytes as text, in the encoding asked for or the one they look like.
pub fn decode(bytes: &[u8], wanted: Option<&str>) -> Result<Text> {
    let encoding = match wanted {
        Some(label) => encoding_named(label)
            .ok_or_else(|| TableError::field(&["reading", "encoding"], "no such encoding"))?,
        None => guess_encoding(bytes)?,
    };
    // Takes a byte order mark away, and goes by it when it names another encoding.
    let (text, encoding, bad) = encoding.decode(bytes);
    let mut text = text.into_owned();
    if text.contains('\0') {
        return Err(TableError::refused(422, "this isn't a CSV or Excel file"));
    }
    let unreadable = if bad { text.matches('\u{fffd}').count() } else { 0 };
    // The lines of an old Mac.
    if !text.contains('\n') && text.contains('\r') {
        text = text.replace('\r', "\n");
    }
    Ok(Text { text, encoding: encoding.name(), unreadable })
}

fn encoding_named(label: &str) -> Option<&'static Encoding> {
    Encoding::for_label(label.as_bytes()).filter(|e| *e != encoding_rs::REPLACEMENT)
}

fn guess_encoding(bytes: &[u8]) -> Result<&'static Encoding> {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return Ok(encoding);
    }
    let start = &bytes[..bytes.len().min(4096)];
    if start.contains(&0) {
        // Letters of most scripts have one zero byte of two in UTF-16.
        let zeros = |odd: usize| start.iter().skip(odd).step_by(2).filter(|b| **b == 0).count();
        let (even, odd) = (zeros(0), zeros(1));
        let half = start.len() / 2;
        return match () {
            () if odd * 3 > half && even * 20 < half => Ok(UTF_16LE),
            () if even * 3 > half && odd * 20 < half => Ok(UTF_16BE),
            () => Err(TableError::refused(422, "this isn't a CSV or Excel file")),
        };
    }
    if mostly_utf8(bytes) {
        return Ok(UTF_8);
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    let mut fed = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n').filter(|line| !line.is_ascii()) {
        let line = &line[..line.len().min(DETECT_BYTES)];
        detector.feed(line, false);
        fed += line.len();
        if fed >= DETECT_BYTES {
            break;
        }
    }
    detector.feed(b"", true);
    Ok(detector.guess(None, Utf8Detection::Deny))
}

/// Whether this is UTF-8, a few damaged places aside.
fn mostly_utf8(bytes: &[u8]) -> bool {
    let (mut good, mut bad) = (0_usize, 0_usize);
    for chunk in bytes.utf8_chunks() {
        good += chunk.valid().bytes().filter(|b| *b >= 0xc0).count();
        bad += usize::from(!chunk.invalid().is_empty());
    }
    bad == 0 || good >= bad * 10
}

/// One record with anything in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The line it starts on, from 1.
    pub line: u32,
    pub fields: Vec<String>,
    /// Its quotes don't follow the rules; read as well as they allow.
    pub odd_quotes: bool,
}

/// The records of a text, without those that hold nothing.
pub struct Records<'a> {
    text: &'a str,
    separator: u8,
    at: usize,
    line: u32,
    /// A quote was opened that nothing closes: from there on quotes are characters like any other.
    quotes_are_text: bool,
    /// Up to here no quote closes a field: a line whose quotes are all broken is searched once.
    none_closes_before: usize,
}

/// Where the first line `sep=;` ends, by which Excel is told the separator, and what it says.
pub fn declared_separator(text: &str) -> Option<(char, usize)> {
    let line = text.split('\n').next()?;
    let rest = line.trim_end_matches('\r');
    let mut said = rest.strip_prefix("sep=").or_else(|| rest.strip_prefix("SEP="))?.chars();
    match (said.next(), said.next()) {
        (Some(c), None) if is_separator(c) => Some((c, (line.len() + 1).min(text.len()))),
        _ => None,
    }
}

pub fn is_separator(c: char) -> bool {
    c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '"' | '\n' | '\r' | '\0')
}

impl<'a> Records<'a> {
    /// `separator` has to pass [`is_separator`].
    pub fn new(text: &'a str, separator: char) -> Self {
        let at = declared_separator(text).map_or(0, |(_, end)| end);
        let line = if at == 0 { 1 } else { 2 };
        let separator = u8::try_from(separator).unwrap_or(b',');
        Self { text, separator, at, line, quotes_are_text: false, none_closes_before: 0 }
    }

    /// The field at `self.at`; moves to the separator or line end behind it.
    fn field(&mut self, odd: &mut bool) -> String {
        let bytes = self.text.as_bytes();
        let ends = |at: usize| match bytes.get(at) {
            None | Some(b'\n') => true,
            Some(b'\r') => matches!(bytes.get(at + 1), None | Some(b'\n')),
            Some(b) => *b == self.separator,
        };
        let plain_end = |mut at: usize| {
            while !ends(at) {
                at += 1;
            }
            at
        };
        let spaces = |mut at: usize| {
            while bytes.get(at) == Some(&b' ') && !ends(at) {
                at += 1;
            }
            at
        };
        let start = self.at;
        let open = spaces(start);
        if bytes.get(open) != Some(&b'"') {
            self.at = plain_end(start);
            return self.text[start..self.at].to_owned();
        }
        if self.quotes_are_text {
            self.at = plain_end(start);
            let field = &self.text[start..self.at];
            return if field.trim() == "\"\"" { String::new() } else { field.to_owned() };
        }
        // To the first quote that isn't doubled.
        let mut at = open + 1;
        let close = loop {
            match bytes[at..].iter().position(|b| *b == b'"') {
                None => break None,
                Some(n) if bytes.get(at + n + 1) == Some(&b'"') => at += n + 2,
                Some(n) => break Some(at + n),
            }
        };
        let Some(mut close) = close else {
            (*odd, self.quotes_are_text) = (true, true);
            self.at = plain_end(start);
            return self.text[start..self.at].to_owned();
        };
        if !ends(spaces(close + 1)) {
            // `"The "Moskva" cruiser",` or `"Bob" Smith,`: up to a closing quote on the same line, or
            // the field as it stands.
            *odd = true;
            let mut later = None;
            if close >= self.none_closes_before {
                let mut at = close + 1;
                while bytes.get(at).is_some_and(|b| *b != b'\n') {
                    if bytes[at] == b'"' && ends(spaces(at + 1)) {
                        later = Some(at);
                        break;
                    }
                    at += 1;
                }
                if later.is_none() {
                    self.none_closes_before = at;
                }
            }
            match later {
                Some(later) => close = later,
                None => {
                    self.at = plain_end(close);
                    return self.text[start..self.at].to_owned();
                }
            }
        }
        let inside = &self.text[open + 1..close];
        self.line += u32::try_from(inside.matches('\n').count()).unwrap_or(0);
        self.at = spaces(close + 1);
        inside.replace("\"\"", "\"").replace("\r\n", "\n")
    }
}

impl Iterator for Records<'_> {
    type Item = Record;

    fn next(&mut self) -> Option<Record> {
        let bytes = self.text.as_bytes();
        while self.at < bytes.len() {
            let mut record = Record { line: self.line, fields: Vec::new(), odd_quotes: false };
            loop {
                let field = self.field(&mut record.odd_quotes);
                // One field too many is enough to refuse the line, and empty ones there say nothing.
                let kept = record.fields.len();
                if kept < MAX_COLUMNS || (kept == MAX_COLUMNS && !field.trim().is_empty()) {
                    record.fields.push(field);
                }
                match bytes.get(self.at) {
                    Some(b) if *b == self.separator => self.at += 1,
                    end => {
                        // Past the line's end, which may be `\r\n`.
                        self.at += if end == Some(&b'\r') { 2 } else { 1 };
                        self.line += 1;
                        break;
                    }
                }
            }
            if record.fields.iter().any(|f| !f.trim().is_empty()) {
                return Some(record);
            }
        }
        None
    }
}

/// The separator most lines agree on; a comma for a file of one column.
pub fn guess_separator(text: &str) -> char {
    if let Some((said, _)) = declared_separator(text) {
        return said;
    }
    let mut end = text.len().min(SAMPLE_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let sample = if end < text.len() { text[..end].rfind('\n').map_or(end, |n| n + 1) } else { end };
    let sample = &text[..sample];
    let mut best = (',', 0_usize, 1_usize);
    for separator in SEPARATORS {
        let widths: Vec<usize> =
            Records::new(sample, separator).take(SAMPLE_RECORDS).map(|r| r.fields.len()).collect();
        let Some(width) = most_common(&widths).filter(|width| *width > 1) else { continue };
        let agree = widths.iter().filter(|w| **w == width).count();
        // agree / widths.len() against the best so far, without fractions.
        if agree * best.2 > best.1 * widths.len() {
            best = (separator, agree, widths.len());
        }
    }
    best.0
}

/// The most common number, the larger of two as common.
pub fn most_common(numbers: &[usize]) -> Option<usize> {
    let mut sorted = numbers.to_vec();
    sorted.sort_unstable();
    sorted.chunk_by(|a, b| a == b).max_by_key(|same| same.len()).map(|same| same[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(text: &str, separator: char) -> Vec<(u32, Vec<String>)> {
        Records::new(text, separator).map(|r| (r.line, r.fields)).collect()
    }

    fn row(line: u32, fields: &[&str]) -> (u32, Vec<String>) {
        (line, fields.iter().map(|f| (*f).to_owned()).collect())
    }

    #[test]
    fn records_know_the_line_they_start_on() {
        let text = "a,b\r\n\r\n\"two\r\nlines\",\"say \"\"hi\"\"\"\n,,\nlast,\"x\"";
        let want = [row(1, &["a", "b"]), row(3, &["two\nlines", "say \"hi\""]), row(6, &["last", "x"])];
        assert_eq!(records(text, ','), want);
        assert_eq!(records("a;b;\n", ';'), [row(1, &["a", "b", ""])]);
        assert_eq!(records("sep=;\na;b", ';'), [row(2, &["a", "b"])]);
        assert_eq!(records("a, \"b, c\" ,d", ','), [row(1, &["a", "b, c", "d"])]);
    }

    #[test]
    fn broken_quotes_cost_one_cell() {
        let text = "\"The \"Moskva\" cruiser\",1\n\"Bob\" Smith,2\n5\" pipe,3\n\"open,4\nnext,\"\"\n";
        let want = [
            row(1, &["The \"Moskva\" cruiser", "1"]),
            row(2, &["\"Bob\" Smith", "2"]),
            row(3, &["5\" pipe", "3"]),
            row(4, &["\"open", "4"]),
            row(5, &["next", ""]),
        ];
        assert_eq!(records(text, ','), want);
        let odd: Vec<bool> = Records::new(text, ',').map(|r| r.odd_quotes).collect();
        assert_eq!(odd, [true, true, false, true, false]);
    }

    #[test]
    fn one_long_line_is_read_once() {
        // Searched again for each field, either of these takes hours.
        for broken in ["\"a\"b,", "\"a\"b\","] {
            let read = records(&broken.repeat(500_000), ',');
            assert_eq!((read.len(), read[0].1.len()), (1, MAX_COLUMNS + 1), "{broken}");
        }
        let read = records(&format!("a,b{}\nc", ",".repeat(500_000)), ',');
        assert_eq!((read[0].1.len(), &read[1]), (MAX_COLUMNS, &row(2, &["c"])));
    }

    #[test]
    fn separators_are_found() {
        for (text, want) in [
            ("a,b\n1,2\n", ','),
            ("Name;Paid\nSmith, John;1,5\nDoe, Jane;2,5\n", ';'),
            ("1,5;2,5\n3,5;4,5\n", ';'),
            ("a\tb\n1\t2, 3\n", '\t'),
            ("only\none\n", ','),
            ("sep=|\na|b\n", '|'),
            ("Exported on 1 May\n\na,b,c\n1,\"x;y\",3\n4,5,6\n", ','),
            ("", ','),
        ] {
            assert_eq!(guess_separator(text), want, "{text}");
        }
    }

    #[test]
    fn encodings_are_found() {
        let text = "Name;Straße\nMüller;Weserstraße\nGrün;Höhe\n";
        let (latin, _, _) = encoding_rs::WINDOWS_1252.encode(text);
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let russian = "Имя;Город\nИван Петров;Москва\nОльга Смирнова;Санкт-Петербург\n";
        let (cyrillic, _, _) = encoding_rs::WINDOWS_1251.encode(russian);
        for (bytes, encoding, want) in [
            (text.as_bytes(), "UTF-8", text),
            (&latin, "windows-1252", text),
            (&utf16, "UTF-16LE", text),
            (&cyrillic, "windows-1251", russian),
        ] {
            let read = decode(bytes, None).unwrap_or_else(|e| panic!("{encoding}: {e}"));
            assert_eq!((read.encoding, read.text.as_str(), read.unreadable), (encoding, want, 0));
        }
        let read = decode("\u{feff}a,b".as_bytes(), None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(read.text, "a,b");
        let mut damaged = "Müller,Größe,Übung,Straße,Ärger,Öl,Süden,Höhe,Mühle,Köln,Fuß".as_bytes().to_vec();
        damaged.push(0xff);
        let read = decode(&damaged, None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((read.encoding, read.unreadable), ("UTF-8", 1));
        assert!(decode(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", None).is_err());
        assert!(decode(b"a,b", Some("klingon")).is_err());
        assert_eq!(decode(b"a\rb", None).map(|t| t.text).ok().as_deref(), Some("a\nb"));
    }
}
