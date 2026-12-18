//! The text of an evidence item, for global search (CORE-007), ported from
//! `heimdall/evidence/text.py`.
//!
//! Kept on `evidence.item.text_content`; Postgres builds the `text_extracted` index from it. Plain
//! text (OCR output, notes, uploads) is taken as it is; WebVTT transcripts lose their header, cue
//! timings and settings; HTML (page captures) keeps its visible text (title included). The blob
//! never changes.

use std::sync::LazyLock;

use regex::Regex;

use crate::html::{self, Handler};
use crate::pystr::{splitlines, strip, take_chars};

/// Larger text is cut here; the tsvector built from it has its own, lower cap (migration 0005).
pub const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_TEXT_CHARS: usize = 1_000_000;

/// Python's `\s` in a `str` pattern (Unicode whitespace and U+001C..U+001F), as a class body.
const PY_SPACE: &str = r"\s\x1c-\x1f";

/// `^\s*(\d{1,2}:)?\d{2}:\d{2}[.,]\d{3}\s+-->\s+`.
static VTT_TIMING: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(r"^[{s}]*(\d{{1,2}}:)?\d{{2}}:\d{{2}}[.,]\d{{3}}[{s}]+-->[{s}]+", s = PY_SPACE))
});
/// `\r?\n\s*\r?\n`: a blank line between cues.
static VTT_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"\r?\n[{s}]*\r?\n", s = PY_SPACE)));
static VTT_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]+>"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"[ \t\x0c\x0b\x{a0}]+"));

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the expressions of this module compile")
}

const SKIP_HTML: [&str; 5] = ["script", "style", "noscript", "template", "svg"];
const BLOCK_HTML: [&str; 22] = [
    "p",
    "div",
    "br",
    "li",
    "tr",
    "td",
    "th",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "header",
    "footer",
    "blockquote",
    "pre",
    "title",
    "dt",
    "dd",
];

pub fn is_text_mime(mime: &str) -> bool {
    mime.starts_with("text/") || mime == "application/xhtml+xml"
}

/// The words to index for evidence of this type, or `None` when it carries no text.
pub fn searchable_text(mime: &str, data: &[u8]) -> Option<String> {
    if !is_text_mime(mime) || data.len() as u64 > MAX_TEXT_BYTES || data[..data.len().min(8192)].contains(&0)
    {
        return None;
    }
    let decoded = String::from_utf8_lossy(data);
    let mut text: String = decoded.trim_start_matches('\u{feff}').to_owned();
    if mime == "text/vtt" || text.starts_with("WEBVTT") {
        text = vtt_text(&text);
    } else if mime == "text/html" || mime == "application/xhtml+xml" {
        text = html_text(&text);
    }
    let tidy = tidy(&text);
    let text = take_chars(&tidy, MAX_TEXT_CHARS);
    (!text.is_empty()).then(|| text.to_owned())
}

/// The spoken words of a WebVTT file, one cue per line.
pub fn vtt_text(vtt: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for block in VTT_BLOCK.split(vtt) {
        let lines = splitlines(strip(block));
        let Some(first) = lines.first() else { continue };
        if ["WEBVTT", "NOTE", "STYLE", "REGION"].iter().any(|p| first.starts_with(p)) {
            continue;
        }
        let Some(timing) = lines.iter().position(|line| VTT_TIMING.is_match(line)) else { continue };
        let words: Vec<&str> =
            lines[timing + 1..].iter().map(|line| strip(line)).filter(|l| !l.is_empty()).collect();
        let words = words.join(" ");
        if !words.is_empty() {
            out.push(VTT_TAG.replace_all(&words, "").into_owned());
        }
    }
    out.join("\n")
}

/// Visible text of a page: no scripts or styles; images by their alt text.
pub fn html_text(page: &str) -> String {
    let mut visible = Visible { parts: String::new(), skip: 0 };
    html::parse(page, &mut visible);
    visible.parts
}

struct Visible {
    parts: String,
    skip: usize,
}

impl Handler for Visible {
    fn start_tag(&mut self, tag: &str, attrs: &[(String, Option<String>)]) {
        if SKIP_HTML.contains(&tag) {
            self.skip += 1;
        } else if BLOCK_HTML.contains(&tag) {
            self.parts.push('\n');
        }
        if tag == "img" && self.skip == 0 {
            // `dict(attrs).get("alt")`: the last `alt` wins.
            let alt = attrs.iter().rev().find(|(name, _)| name == "alt").and_then(|(_, v)| v.as_deref());
            if let Some(alt) = alt.filter(|a| !a.is_empty()) {
                self.parts.push(' ');
                self.parts.push_str(alt);
                self.parts.push(' ');
            }
        }
    }

    fn end_tag(&mut self, tag: &str) {
        if SKIP_HTML.contains(&tag) {
            self.skip = self.skip.saturating_sub(1);
        } else if BLOCK_HTML.contains(&tag) {
            self.parts.push('\n');
        }
    }

    fn data(&mut self, data: &str) {
        if self.skip == 0 {
            self.parts.push_str(data);
        }
    }
}

fn tidy(text: &str) -> String {
    let lines: Vec<String> = splitlines(text)
        .into_iter()
        .map(|line| strip(&SPACES.replace_all(line, " ")).to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}
