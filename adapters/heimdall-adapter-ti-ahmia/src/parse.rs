//! Pure parsing (04 §3 rule 2): Ahmia's search form, and an engine's result page → one
//! [`OnionHit`] per page on an onion service.
//!
//! The pages come from onion services, so they are read as hostile: as flat text with one pass over
//! their tags, never as a tree, so neither nesting nor what is left open costs anything. Only single
//! tags and texts without tags go through the HTML parser, which decodes their character references.

use heimdall_adapter_sdk::html::Document;
use heimdall_adapter_sdk::pystr::{collapse_space, prefix, strip};
use heimdall_ftm::normalize::{canonical_url, onion};
use heimdall_ftm::pyurl::{parse_qsl, urlsplit};
use serde::{Deserialize, Serialize};

/// Longer titles and descriptions are cut: an engine shows whatever the page says of itself.
const MAX_TITLE_CHARS: usize = 300;
const MAX_DESCRIPTION_CHARS: usize = 1000;
/// Longer addresses are no page anyone links to; the graph's URL limit is about this too.
const MAX_URL_CHARS: usize = 2000;
/// Hidden fields sent back with a search. Ahmia's form has one or two.
const MAX_FIELDS: usize = 10;
/// What Ahmia writes in place of a description it hasn't got.
const NO_DESCRIPTION: [&str; 2] = ["No description provided", "None"];

/// One page a search engine listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnionHit {
    /// `ahmia`, or the name the operator gave the engine.
    pub engine: String,
    pub query: String,
    /// From 1, in the engine's order.
    pub rank: usize,
    pub url: String,
    /// 03 §3, so the same page found by other engines or captured later groups with it.
    pub canonical_url: String,
    /// The service, `<56 characters>.onion`, without subdomains.
    pub onion_address: String,
    pub title: Option<String>,
    /// The engine's extract of the page.
    pub description: Option<String>,
    /// When the engine last saw the page, as it wrote it.
    pub last_seen: Option<String>,
    /// The captured result page this hit was read from.
    pub evidence_sha256: Option<String>,
}

/// Elements whose content is text to the parser and never shown, up to their closing tag.
const RAW: [&str; 5] = ["script", "style", "noscript", "template", "textarea"];

struct Tag<'a> {
    start: usize,
    end: usize,
    closing: bool,
    name: String,
    raw: &'a str,
}

/// The tags of a page in order, without comments and what is inside [`RAW`] elements. One pass:
/// whatever is left open ends the page, as it does for a browser.
struct Tags<'a> {
    html: &'a str,
    at: usize,
}

fn tags(html: &str) -> Tags<'_> {
    Tags { html, at: 0 }
}

/// Where the tag starting at `start` ends, after its `>`. A `>` in a quoted attribute value doesn't
/// end it.
fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    let mut value = false; // after a `=`, where a quote opens a value
    for (i, b) in html.bytes().enumerate().skip(start) {
        match (quote, b) {
            (Some(q), _) if q == b => (quote, value) = (None, false),
            (Some(_), _) => {}
            (None, b'>') => return Some(i + 1),
            (None, b'=') => value = true,
            (None, b'"' | b'\'') if value => quote = Some(b),
            (None, _) if b.is_ascii_whitespace() => {}
            (None, _) => value = false,
        }
    }
    None
}

/// Where `</name` next stands, in any case.
fn closing(html: &str, from: usize, name: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut at = from;
    while let Some(found) = html[at..].find("</") {
        let start = at + found;
        let end = start + 2 + name.len();
        if bytes.get(start + 2..end).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes())) {
            return Some(start);
        }
        at = start + 2;
    }
    None
}

impl<'a> Iterator for Tags<'a> {
    type Item = Tag<'a>;

    fn next(&mut self) -> Option<Tag<'a>> {
        let html = self.html;
        loop {
            let start = self.at + html[self.at..].find('<')?;
            let rest = &html[start + 1..];
            if rest.starts_with("!--") {
                self.at = start + 4 + html[start + 4..].find("-->")? + 3;
                continue;
            }
            let is_closing = rest.starts_with('/');
            let name: String = rest[usize::from(is_closing)..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<String>()
                .to_ascii_lowercase();
            if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
                self.at = start + 1; // a `<` in the text, or a doctype
                continue;
            }
            let end = tag_end(html, start + 1)?;
            self.at = end;
            if !is_closing && RAW.contains(&name.as_str()) {
                self.at = closing(html, end, &name).unwrap_or(html.len());
            }
            return Some(Tag { start, end, closing: is_closing, name, raw: &html[start..end] });
        }
    }
}

/// The attributes of one tag, decoded.
struct Attrs(Document);

impl Attrs {
    fn of(tag: &Tag<'_>) -> Self {
        Self(Document::parse(tag.raw))
    }

    fn get(&self, name: &str) -> Option<&str> {
        // The parser wraps the tag in html, head and body, which have no attributes here.
        (0..self.0.nodes.len()).find_map(|n| self.0.attr(n, name)).map(strip).filter(|v| !v.is_empty())
    }
}

/// The words of a piece of the page, its tags dropped.
fn words(html: &str, max: usize) -> Option<String> {
    let mut text = String::new();
    let mut at = 0;
    let mut pieces = tags(html);
    while let Some(tag) = pieces.next() {
        text.push_str(&html[at..tag.start]);
        text.push(' ');
        at = pieces.at;
    }
    text.push_str(&html[at..]);
    let doc = Document::parse(&text.replace('<', "&lt;"));
    let text = collapse_space(&doc.text(doc.root(), ""));
    let text = strip(prefix(strip(&text), max));
    (!text.is_empty()).then(|| text.to_owned())
}

/// The hidden fields of a start page's search form, to be sent with the search. Ahmia's form carries
/// a field whose name and value change; a search without it is sent back to the start page. `None`
/// when the page has no search form.
pub fn form_fields(html: &str) -> Option<Vec<(String, String)>> {
    let mut form: Option<(bool, Vec<(String, String)>)> = None;
    for tag in tags(html) {
        match (tag.name.as_str(), tag.closing) {
            ("form", false) => form = Some((false, Vec::new())),
            ("form", true) => {
                if let Some((true, fields)) = form.take() {
                    return Some(fields);
                }
            }
            ("input", _) => {
                let Some((searches, fields)) = &mut form else { continue };
                let attrs = Attrs::of(&tag);
                let Some(name) = attrs.get("name") else { continue };
                if name == "q" {
                    *searches = true;
                } else if attrs.get("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
                    && fields.len() < MAX_FIELDS
                {
                    fields.push((name.to_owned(), attrs.get("value").unwrap_or_default().to_owned()));
                }
            }
            _ => {}
        }
    }
    // A form left open to the end of the page.
    form.and_then(|(searches, fields)| searches.then_some(fields))
}

/// The page a link leads to and the onion service it is on: the link itself, or, for a link that
/// stays with the engine, an address in one of its parameters. `None` for a link that leads to
/// neither, or only to the engine's own service.
///
/// Ahmia writes `/search/redirect?search_term=…&redirect_url=http://….onion/?a=1&b=2`: the address
/// comes last and as it is, not percent-encoded, so its own `&` and `%20` belong to it.
fn onion_target(href: &str, own: Option<&str>) -> Option<(String, String)> {
    let page = |url: &str| {
        let url = strip(url);
        let parts = urlsplit(url).ok()?;
        if !matches!(parts.scheme.as_str(), "http" | "https") || url.len() > MAX_URL_CHARS {
            return None;
        }
        let address = onion(&parts.hostname()?).ok()?;
        (own != Some(address.as_str())).then(|| (url.to_owned(), address))
    };
    page(href).or_else(|| {
        if let Some((_, url)) = href.split_once("&redirect_url=")
            && ["http://", "https://"].iter().any(|scheme| url.starts_with(scheme))
        {
            return page(url);
        }
        let query = urlsplit(href).ok()?.query;
        parse_qsl(&query).iter().find_map(|(_, value)| page(value))
    })
}

/// The pages a result page lists: every link that leads to an onion service other than the engine's
/// own (`own`, its address). The title is the link's text; the description is the first paragraph
/// after it and the date the first `data-timestamp`, both before the next result. A page linked
/// twice counts once, and at most `max` are read. Read this way, a change of the page's layout costs
/// a description, not a result.
pub fn parse_results(html: &str, engine: &str, own: Option<&str>, max: usize) -> Vec<OnionHit> {
    let mut hits: Vec<OnionHit> = Vec::new();
    // The hit the text being read belongs to, and where its link's or paragraph's text began.
    let mut current: Option<usize> = None;
    let mut link: Option<usize> = None;
    let mut paragraph: Option<usize> = None;
    for tag in tags(html) {
        match (tag.name.as_str(), tag.closing) {
            ("a", false) => {
                let attrs = Attrs::of(&tag);
                let Some((url, address)) = attrs.get("href").and_then(|h| onion_target(h, own)) else {
                    link = None;
                    continue;
                };
                let canonical = canonical_url(&url);
                let known = hits.iter().position(|h| h.canonical_url == canonical);
                if known.is_none() && hits.len() == max {
                    break;
                }
                let at = known.unwrap_or_else(|| {
                    hits.push(OnionHit {
                        engine: engine.to_owned(),
                        query: String::new(),
                        rank: hits.len() + 1,
                        url,
                        canonical_url: canonical,
                        onion_address: address,
                        title: None,
                        description: None,
                        last_seen: None,
                        evidence_sha256: None,
                    });
                    hits.len() - 1
                });
                (current, link, paragraph) = (Some(at), Some(tag.end), None);
            }
            ("a", true) => {
                if let (Some(at), Some(from)) = (current, link.take())
                    && hits[at].title.is_none()
                {
                    hits[at].title = words(&html[from..tag.start], MAX_TITLE_CHARS);
                }
            }
            // The next entry of the list, though it may lead nowhere.
            ("li", _) => (current, link, paragraph) = (None, None, None),
            ("p", false) if link.is_none() => paragraph = Some(tag.end),
            ("p", true) => {
                if let (Some(at), Some(from)) = (current, paragraph.take())
                    && hits[at].description.is_none()
                {
                    hits[at].description = words(&html[from..tag.start], MAX_DESCRIPTION_CHARS)
                        .filter(|text| !NO_DESCRIPTION.contains(&text.as_str()));
                }
            }
            (_, false) if tag.raw.contains("data-timestamp") => {
                if let Some(at) = current
                    && hits[at].last_seen.is_none()
                {
                    hits[at].last_seen =
                        Attrs::of(&tag).get("data-timestamp").map(|t| prefix(t, 40).to_owned());
                }
            }
            _ => {}
        }
    }
    hits
}
