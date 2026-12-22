//! From an evidence item's text to the passages worth searching (pure, 04 §3 rule 2).
//!
//! The API takes a short claim, not a document. A short text is searched whole; a longer one is
//! split into sentences and its first few are searched, since a post, an article (title first) and
//! a chat message state their claim early.

use std::sync::LazyLock;

use heimdall_adapter_sdk::html::Document;
use heimdall_adapter_sdk::pystr::{collapse_space, len, prefix, strip};
use regex::Regex;

/// The longest passage sent, in characters; longer sentences are cut at a word.
pub const MAX_PASSAGE_CHARS: usize = 200;
/// A sentence with fewer words is a heading, a label or a menu entry, not a claim.
const MIN_WORDS: usize = 4;
/// The same for scripts written without spaces, in characters.
const MIN_UNSPACED_CHARS: usize = 8;

fn re(pattern: &str) -> Regex {
    #[allow(clippy::expect_used)] // constant patterns; every test of this module compiles them
    Regex::new(pattern).expect("the expressions of this module compile")
}

/// Elements whose content isn't what the page says, comments, and block boundaries. `form` isn't one
/// of them: some sites wrap the whole page in a form. The page is
/// read as flat text and never as a tree, so nesting depth in a hostile page costs nothing.
static HIDDEN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let tags =
        ["script", "style", "noscript", "template", "svg", "nav", "footer", "aside", "button", "select"];
    let mut out = vec![re(r"(?s)<!--.*?-->")];
    out.extend(tags.iter().map(|t| re(&format!(r"(?is)<{t}(?:\s[^>]*)?>.*?</{t}\s*>"))));
    out
});
static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)</?(?:title|p|div|br|li|ul|ol|tr|td|th|h[1-6]|section|article|header|main|blockquote|pre|dt|dd|figcaption)(?:[\s/][^>]*)?>",
    )
});
static TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)</?[a-zA-Z!?][^>]*>"));
static BLANK_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"\n[ \t\r\x0b\x0c]*\n"));

/// The paragraphs of an evidence item, or None when its type or content isn't text.
pub fn paragraphs(mime: &str, data: &[u8]) -> Option<Vec<String>> {
    let html = matches!(mime, "text/html" | "application/xhtml+xml");
    if !(html || mime.starts_with("text/")) || data.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let text = if html {
        html_text(&text)
    } else if mime == "text/vtt" || text.starts_with("WEBVTT") {
        vtt_text(&text)
    } else {
        text
    };
    Some(
        BLANK_LINE
            .split(&text)
            .map(|p| strip(&collapse_space(p)).to_owned())
            .filter(|p| !p.is_empty())
            .collect(),
    )
}

/// A page's visible text, a blank line between blocks.
fn html_text(page: &str) -> String {
    // Line breaks in the source are plain spaces.
    let mut text = page.replace('\n', " ");
    for hidden in HIDDEN.iter() {
        text = hidden.replace_all(&text, " ").into_owned();
    }
    let text = BLOCK.replace_all(&text, "\n\n");
    let text = TAG.replace_all(&text, "");
    // What is left has no elements; parsing it decodes the character references.
    let doc = Document::parse(&text.replace('<', "&lt;"));
    doc.text(doc.root(), "")
}

/// The words of a WebVTT transcript as one paragraph.
fn vtt_text(vtt: &str) -> String {
    let mut words = Vec::new();
    for block in BLANK_LINE.split(vtt) {
        let mut lines = block.lines().skip_while(|line| !line.contains("-->"));
        if lines.next().is_some() {
            words.extend(lines.map(|line| TAG.replace_all(line, "").into_owned()));
        }
    }
    words.join(" ")
}

/// Written without spaces between words (Thai, kana, Han).
fn unspaced(c: char) -> bool {
    matches!(c, '\u{0e00}'..='\u{0e7f}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}')
}

fn states_something(sentence: &str) -> bool {
    let words = sentence.split(' ').filter(|w| w.chars().any(char::is_alphabetic)).count();
    words >= MIN_WORDS || sentence.chars().filter(|c| unspaced(*c)).count() >= MIN_UNSPACED_CHARS
}

/// The sentences of a paragraph, each with its closing mark.
fn sentences(paragraph: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = paragraph.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let ends = match c {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' | '…' | '؟' | '।' => chars.peek().is_none_or(|(_, next)| *next == ' '),
            _ => false,
        };
        if ends {
            let end = at + c.len_utf8();
            out.push(paragraph[start..end].trim());
            start = end;
        }
    }
    out.push(paragraph[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// `text` cut to `max` characters, at a word where there is one.
pub fn cut(text: &str, max: usize) -> &str {
    if len(text) <= max {
        return text;
    }
    let head = prefix(text, max);
    let mid_word = !text[head.len()..].starts_with(' ');
    match head.rfind(' ') {
        Some(space) if mid_word => &head[..space],
        _ => head.trim_end(),
    }
}

/// What to search for: the whole text when it is short, else its first `max` sentences that state
/// something, in order and without repeats. Empty when there are no words at all.
pub fn passages(paragraphs: &[String], max: usize) -> Vec<String> {
    let whole = paragraphs.join(" ");
    if !whole.chars().any(char::is_alphabetic) {
        return Vec::new();
    }
    if len(&whole) <= MAX_PASSAGE_CHARS {
        return vec![whole];
    }
    let mut out: Vec<String> = Vec::new();
    for sentence in paragraphs.iter().flat_map(|p| sentences(p)).filter(|s| states_something(s)) {
        if out.len() >= max {
            break;
        }
        let passage = cut(sentence, MAX_PASSAGE_CHARS);
        if !out.iter().any(|seen| seen.to_lowercase() == passage.to_lowercase()) {
            out.push(passage.to_owned());
        }
    }
    if out.is_empty() {
        out.push(cut(&whole, MAX_PASSAGE_CHARS).to_owned());
    }
    out
}
