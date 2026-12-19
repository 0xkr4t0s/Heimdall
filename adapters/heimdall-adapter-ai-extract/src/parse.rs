//! The pure parts of `ai_extract`: the model's output schema, the source description, chunking,
//! finding each cited passage in the text, and ordering entities so links point at entities already
//! emitted. No I/O. Port of `backend/heimdall/adapters/ai_extract/parse.py`.
//!
//! Python counts a string in code points, and every offset the reference stores is one, so texts
//! are held as `[char]` here wherever a position matters.

use std::collections::HashSet;

use heimdall_adapter_sdk::context::{Citation, StructuredOutput};
use heimdall_adapter_sdk::pystr;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::pycase;

/// What the prompt (`extract_entities.v1`) asks for, each with its link properties. Anything else
/// the model returns is dropped.
pub const SCHEMATA: [(&str, &[&str]); 16] = [
    ("Person", &[]),
    ("Organization", &[]),
    ("Company", &[]),
    ("PublicBody", &[]),
    ("UserAccount", &["owner"]),
    ("HdDomain", &[]),
    ("HdIpAddress", &[]),
    ("Address", &[]),
    ("Vessel", &["owner", "operator"]),
    ("Ownership", &["owner", "asset"]),
    ("Employment", &["employer", "employee"]),
    ("Membership", &["member", "organization"]),
    ("Directorship", &["director", "organization"]),
    ("Family", &["person", "relative"]),
    ("Associate", &["person", "associate"]),
    ("UnknownLink", &["subject", "object"]),
];
pub const MAX_QUOTE: usize = 1000;
pub const MAX_VALUE: usize = 2000;

/// AI-002: a value must appear in the passage it cites. Properties the prompt asks to normalise
/// (ISO dates, countries) can't be matched letter for letter: a date needs its year in the passage,
/// and the countries and gender (which FtM turns into codes anyway) aren't matched.
pub const DATE_PROPS: [&str; 4] = ["birthDate", "incorporationDate", "startDate", "endDate"];
pub const UNMATCHED_PROPS: [&str; 5] = ["country", "nationality", "jurisdiction", "flag", "gender"];
pub const PHONE_PROPS: [&str; 1] = ["phone"];

/// The link properties of an offered schema; None for a schema the prompt doesn't offer.
pub fn links_of(schema: &str) -> Option<&'static [&'static str]> {
    SCHEMATA.iter().find(|(name, _)| *name == schema).map(|(_, links)| *links)
}

// ---------- the model's output (structured output, ADR-0010) ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtractedValue {
    pub prop: String,
    pub value: String,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtractedLink {
    pub prop: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtractedEntity {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub properties: Vec<ExtractedValue>,
    pub links: Vec<ExtractedLink>,
}

/// The model's answer to `extract_entities`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Extraction {
    pub entities: Vec<ExtractedEntity>,
}

fn text_of(object: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
    object.get(name)?.as_str().map(str::to_owned)
}

impl Extraction {
    /// Reads the output as pydantic validates it: objects only where a model is expected (serde's
    /// derive would also build a struct from an array), text only where a string is, every field
    /// present, anything else in an object ignored. None where pydantic refuses.
    pub fn from_value(value: &Value) -> Option<Self> {
        let mut entities = Vec::new();
        for entity in value.as_object()?.get("entities")?.as_array()? {
            let entity = entity.as_object()?;
            let mut properties = Vec::new();
            for item in entity.get("properties")?.as_array()? {
                let item = item.as_object()?;
                properties.push(ExtractedValue {
                    prop: text_of(item, "prop")?,
                    value: text_of(item, "value")?,
                    quote: text_of(item, "quote")?,
                });
            }
            let mut links = Vec::new();
            for item in entity.get("links")?.as_array()? {
                let item = item.as_object()?;
                links.push(ExtractedLink {
                    prop: text_of(item, "prop")?,
                    reference: text_of(item, "ref")?,
                    quote: text_of(item, "quote")?,
                });
            }
            entities.push(ExtractedEntity {
                reference: text_of(entity, "ref")?,
                kind: text_of(entity, "type")?,
                properties,
                links,
            });
        }
        Some(Self { entities })
    }
}

impl<'de> Deserialize<'de> for Extraction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(&value).ok_or_else(|| serde::de::Error::custom("output does not match Extraction"))
    }
}

impl StructuredOutput for Extraction {
    const NAME: &'static str = "Extraction";

    fn json_schema() -> Value {
        let text = |title: &str| json!({"title": title, "type": "string"});
        json!({
            "$defs": {
                "ExtractedEntity": {
                    "properties": {
                        "ref": text("Ref"),
                        "type": text("Type"),
                        "properties": {
                            "items": {"$ref": "#/$defs/ExtractedValue"},
                            "title": "Properties",
                            "type": "array"
                        },
                        "links": {
                            "items": {"$ref": "#/$defs/ExtractedLink"},
                            "title": "Links",
                            "type": "array"
                        }
                    },
                    "required": ["ref", "type", "properties", "links"],
                    "title": "ExtractedEntity",
                    "type": "object"
                },
                "ExtractedLink": {
                    "properties": {"prop": text("Prop"), "ref": text("Ref"), "quote": text("Quote")},
                    "required": ["prop", "ref", "quote"],
                    "title": "ExtractedLink",
                    "type": "object"
                },
                "ExtractedValue": {
                    "properties": {"prop": text("Prop"), "value": text("Value"), "quote": text("Quote")},
                    "required": ["prop", "value", "quote"],
                    "title": "ExtractedValue",
                    "type": "object"
                }
            },
            "properties": {
                "entities": {
                    "items": {"$ref": "#/$defs/ExtractedEntity"},
                    "title": "Entities",
                    "type": "array"
                }
            },
            "required": ["entities"],
            "title": "Extraction",
            "type": "object"
        })
    }
}

// ---------- the prompt's {{source}} ----------

/// What the evidence text is, for the prompt: its kind, then where it came from.
pub fn describe_source(
    mime: &str,
    origin: &str,
    source_url: Option<&str>,
    original_name: Option<&str>,
) -> String {
    let what = match mime {
        "text/html" | "application/xhtml+xml" => "the visible text of a captured web page",
        "text/vtt" => "a transcript of speech in a video or audio file",
        _ if origin == "derived" => "text read from an image (OCR)",
        _ => "a text document",
    };
    fn filled(text: Option<&str>) -> Option<&str> {
        text.filter(|t| !t.is_empty())
    }
    match (filled(source_url), filled(original_name)) {
        (Some(url), _) => format!("{what} from {url}"),
        (None, Some(name)) => format!("{what} named {name}"),
        (None, None) => what.to_owned(),
    }
}

// ---------- chunks ----------

/// `text[start:end]` for a start that isn't negative: a negative end counts from the end, as
/// Python's does.
fn py_slice(text: &[char], start: i64, end: i64) -> &[char] {
    let n = i64::try_from(text.len()).unwrap_or(i64::MAX);
    let end = if end < 0 { (end + n).max(0) } else { end.min(n) };
    let start = start.clamp(0, n);
    if end <= start {
        return &[];
    }
    let at = |i: i64| usize::try_from(i).unwrap_or(0);
    &text[at(start)..at(end)]
}

/// `window.rfind(sep)`: where the last `sep` starts, or -1.
fn rfind(window: &[char], sep: &[char]) -> i64 {
    if sep.len() > window.len() {
        return -1;
    }
    (0..=window.len() - sep.len())
        .rev()
        .find(|&i| window[i..i + sep.len()] == *sep)
        .map_or(-1, |i| i64::try_from(i).unwrap_or(i64::MAX))
}

/// Up to `limit` pieces of at most `size` characters, as (offset, piece) with
/// `text[offset:offset + len(piece)] == piece`. Pieces end at a paragraph or line break, or at
/// whitespace, where one is in the second half of the piece. Offsets count characters.
///
/// A `size` of zero or less does what the reference's arithmetic does with it (empty or
/// overlapping pieces), `limit` still bounding the count.
pub fn chunks(text: &str, size: i64, limit: i64) -> Vec<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let n = i64::try_from(chars.len()).unwrap_or(i64::MAX);
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut start: i64 = 0;
    while start < n && i64::try_from(out.len()).unwrap_or(i64::MAX) < limit {
        let mut end = n.min(start.saturating_add(size));
        if end < n {
            let window = py_slice(&chars, start, end);
            for sep in [&['\n', '\n'][..], &['\n'][..], &[' '][..]] {
                let cut = rfind(window, sep);
                if cut >= size.div_euclid(2) {
                    end = start + cut + i64::try_from(sep.len()).unwrap_or(0);
                    break;
                }
            }
        }
        out.push((usize::try_from(start).unwrap_or(0), py_slice(&chars, start, end).iter().collect()));
        start = end;
    }
    out
}

// ---------- citations ----------

/// Straight, curly and guillemet quote marks, and the space.
const QUOTE_MARKS: &str = "\"'\u{201c}\u{201d}\u{2018}\u{2019}\u{ab}\u{bb} ";

fn find(text: &[char], needle: &[char]) -> Option<usize> {
    if needle.len() > text.len() {
        return None;
    }
    (0..=text.len() - needle.len()).find(|&i| text[i..i + needle.len()] == *needle)
}

/// `re.search(r"\s+".join(re.escape(token) for token in tokens), text)`: the tokens in order, any
/// run of whitespace between them. A token never starts with whitespace, so the run between two
/// tokens is always the whole run, and the first start that fits is the match.
fn search(text: &[char], tokens: &[Vec<char>], same: impl Fn(char, char) -> bool) -> Option<(usize, usize)> {
    'start: for start in 0..=text.len() {
        let mut at = start;
        for (k, token) in tokens.iter().enumerate() {
            if k > 0 {
                let run = text[at..].iter().take_while(|c| pystr::is_space(**c)).count();
                if run == 0 {
                    continue 'start;
                }
                at += run;
            }
            if at + token.len() > text.len() {
                continue 'start;
            }
            if !token.iter().zip(&text[at..]).all(|(p, c)| same(*p, *c)) {
                continue 'start;
            }
            at += token.len();
        }
        return Some((start, at));
    }
    None
}

/// Where `quote` is in `text`, as character offsets: exactly, then with any run of whitespace
/// matching any other, then also ignoring case (as Python's `re.IGNORECASE` does). Quote marks and
/// ellipses the model wrapped it in don't count.
pub fn locate_in(text: &[char], quote: &str) -> Option<(usize, usize)> {
    let q = pystr::strip_chars(pystr::strip(quote), QUOTE_MARKS);
    let q = q.strip_prefix("...").unwrap_or(q);
    let q = pystr::strip(q.strip_suffix("...").unwrap_or(q));
    let q = q.strip_prefix('…').unwrap_or(q);
    let q = pystr::strip(q.strip_suffix('…').unwrap_or(q));
    if q.is_empty() {
        return None;
    }
    let needle: Vec<char> = q.chars().collect();
    if let Some(at) = find(text, &needle) {
        return Some((at, at + needle.len()));
    }
    let tokens: Vec<Vec<char>> =
        q.split(pystr::is_space).filter(|t| !t.is_empty()).map(|t| t.chars().collect()).collect();
    search(text, &tokens, |p, c| p == c).or_else(|| search(text, &tokens, pycase::matches_ignoring_case))
}

/// [`locate_in`] for a `str`.
pub fn locate(text: &str, quote: &str) -> Option<(usize, usize)> {
    locate_in(&text.chars().collect::<Vec<_>>(), quote)
}

// ---------- plan: what to emit, in which order ----------

/// A Python `dict` with text keys: each key once, in the order first set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ordered<V>(Vec<(String, V)>);

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<V> Ordered<V> {
    pub fn get(&self, key: &str) -> Option<&V> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.0.iter().map(|(_, v)| v)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `d[key] = value`: a key set again keeps its place.
    pub fn set(&mut self, key: &str, value: V) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = (&str, &mut V)> {
        self.0.iter_mut().map(|(k, v)| (k.as_str(), v))
    }
}

impl<V: Default> Ordered<V> {
    /// `d.setdefault(key, V())`.
    pub fn entry(&mut self, key: &str) -> &mut V {
        let at = match self.0.iter().position(|(k, _)| k == key) {
            Some(at) => at,
            None => {
                self.0.push((key.to_owned(), V::default()));
                self.0.len() - 1
            }
        };
        &mut self.0[at].1
    }
}

/// One entity to emit. `links` map a property to refs of other planned entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    /// `<chunk index>:<the model's ref>`: refs are scoped to their chunk.
    pub reference: String,
    pub schema: String,
    pub props: Ordered<Vec<String>>,
    /// `citations[prop][value]`.
    pub citations: Ordered<Ordered<Citation>>,
    pub links: Ordered<Vec<String>>,
    /// `link_citations[prop][target ref]`.
    pub link_citations: Ordered<Ordered<Citation>>,
}

impl Planned {
    fn new(reference: &str, schema: &str) -> Self {
        Self {
            reference: reference.to_owned(),
            schema: schema.to_owned(),
            props: Ordered::default(),
            citations: Ordered::default(),
            links: Ordered::default(),
            link_citations: Ordered::default(),
        }
    }

    /// The model's own ref: `ref.split(":", 1)[1]`.
    pub fn label(&self) -> &str {
        label_of(&self.reference)
    }
}

/// `ref.split(":", 1)[1]`: a planned ref without its chunk index.
pub fn label_of(reference: &str) -> &str {
    reference.split_once(':').map_or("", |(_, label)| label)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Links only point at entities earlier in the list.
    pub entities: Vec<Planned>,
    /// Why each left-out value or entity was left out, for the run log.
    pub dropped: Vec<String>,
}

/// `" ".join(value.split()).casefold()`.
fn fold(value: &str) -> String {
    let squashed: Vec<&str> = value.split(pystr::is_space).filter(|part| !part.is_empty()).collect();
    pycase::casefold(&squashed.join(" "))
}

/// Python's `\d`: a Unicode decimal digit.
fn is_digit(c: char) -> bool {
    pystr::digit_value(c).is_some()
}

/// Whether the cited passage states `value` (AI-002): the value, case-folded with whitespace
/// collapsed, is in it; a phone's digits are; a date's year is. Countries and gender aren't checked.
pub fn supports(prop: &str, value: &str, passage: &str) -> bool {
    if UNMATCHED_PROPS.contains(&prop) {
        return true;
    }
    if DATE_PROPS.contains(&prop) {
        let year: String = pystr::strip(value).chars().take(4).collect();
        return year.chars().count() == 4 && year.chars().all(is_digit) && passage.contains(&year);
    }
    if PHONE_PROPS.contains(&prop) {
        let digits: Vec<char> = value.chars().filter(|c| is_digit(*c)).collect();
        let tail: String = digits[digits.len().saturating_sub(7)..].iter().collect();
        let stated: String = passage.chars().filter(|c| is_digit(*c)).collect();
        return digits.len() >= 5 && stated.contains(&tail);
    }
    fold(passage).contains(&fold(value))
}

fn cite(text: &[char], offset: usize, quote: &str) -> Option<Citation> {
    if pystr::len(quote) > MAX_QUOTE {
        return None;
    }
    let (start, end) = locate_in(text, quote)?;
    Some(Citation {
        quote: text[start..end].iter().collect(),
        start: (offset + start) as u64,
        end: (offset + end) as u64,
    })
}

/// Turn each chunk's extraction, as (offset, chunk text, extraction), into entities to emit.
///
/// Values whose quote isn't in the chunk, or whose quote doesn't state them, are dropped (AI-002:
/// every statement cites the text that says it), as are schemata and links the prompt doesn't
/// offer, links to refs the model never defined, and entities left with nothing to state. Refs are
/// scoped to their chunk.
pub fn plan(extractions: &[(usize, &str, &Extraction)]) -> Plan {
    let mut dropped: Vec<String> = Vec::new();
    let mut found: Ordered<Option<Planned>> = Ordered::default();
    for (index, (offset, text, extraction)) in extractions.iter().enumerate() {
        let text: Vec<char> = text.chars().collect();
        for ent in &extraction.entities {
            let label = &ent.reference;
            let Some(link_props) = links_of(&ent.kind) else {
                dropped.push(format!("{label}: schema {} is not offered", pystr::repr(&ent.kind)));
                continue;
            };
            let reference = format!("{index}:{label}");
            let item = found.entry(&reference).get_or_insert_with(|| Planned::new(&reference, &ent.kind));
            if item.schema != ent.kind {
                dropped.push(format!("{label}: defined twice with different schemata"));
                continue;
            }
            for v in &ent.properties {
                let value = pystr::strip(&v.value);
                if value.is_empty() || pystr::len(value) > MAX_VALUE {
                    dropped.push(format!("{label}.{}: empty or too long", v.prop));
                    continue;
                }
                if link_props.contains(&v.prop.as_str()) {
                    dropped.push(format!("{label}.{}: is a link, not a value", v.prop));
                    continue;
                }
                let Some(cited) = cite(&text, *offset, &v.quote) else {
                    dropped.push(format!("{label}.{}: quote not found in the text", v.prop));
                    continue;
                };
                if !supports(&v.prop, value, &cited.quote) {
                    let shown = pystr::repr(pystr::prefix(value, 80));
                    dropped.push(format!("{label}.{}: {shown} is not in its quote", v.prop));
                    continue;
                }
                let values = item.props.entry(&v.prop);
                if !values.iter().any(|known| known == value) {
                    values.push(value.to_owned());
                    item.citations.entry(&v.prop).set(value, cited);
                }
            }
            for link in &ent.links {
                if !link_props.contains(&link.prop.as_str()) {
                    dropped.push(format!("{label}.{}: not a link of {}", link.prop, ent.kind));
                    continue;
                }
                let Some(cited) = cite(&text, *offset, &link.quote) else {
                    dropped.push(format!("{label}.{}: quote not found in the text", link.prop));
                    continue;
                };
                let target = format!("{index}:{}", link.reference);
                let targets = item.links.entry(&link.prop);
                if !targets.contains(&target) {
                    targets.push(target.clone());
                    item.link_citations.entry(&link.prop).set(&target, cited);
                }
            }
        }
    }

    let mut ordered: Vec<Planned> = Vec::new();
    let mut done: HashSet<String> = HashSet::new();
    let mut pending: Vec<Planned> = found.0.into_iter().filter_map(|(_, item)| item).collect();
    while !pending.is_empty() {
        let is_ready = |p: &Planned| p.links.values().all(|targets| targets.iter().all(|t| done.contains(t)));
        if !pending.iter().any(is_ready) {
            // Links to refs never defined (or dropped) go; if none did, it's a cycle: cut it.
            let mut alive: HashSet<String> = done.clone();
            alive.extend(pending.iter().map(|q| q.reference.clone()));
            if !cut(&mut pending, &mut dropped, |t| alive.contains(t)) {
                cut(&mut pending[..1], &mut dropped, |t| done.contains(t));
            }
            continue;
        }
        let (ready, rest): (Vec<Planned>, Vec<Planned>) = pending.into_iter().partition(is_ready);
        pending = rest;
        for p in ready {
            let nothing = p.props.values().all(Vec::is_empty) && p.links.values().all(Vec::is_empty);
            if nothing {
                dropped.push(format!("{}: nothing cited to state", p.reference));
                continue;
            }
            done.insert(p.reference.clone());
            ordered.push(p);
        }
    }
    Plan { entities: ordered, dropped }
}

/// Drop the links `keep` turns down. True when any went.
fn cut(items: &mut [Planned], dropped: &mut Vec<String>, keep: impl Fn(&str) -> bool) -> bool {
    let mut any = false;
    for p in items {
        let label = label_of(&p.reference).to_owned();
        let mut emptied: Vec<(String, HashSet<String>)> = Vec::new();
        for (prop, targets) in p.links.iter_mut() {
            for t in targets.iter().filter(|t| !keep(t)) {
                dropped.push(format!("{label}.{prop}: link to {} unresolved", label_of(t)));
                any = true;
            }
            targets.retain(|t| keep(t));
            emptied.push((prop.to_owned(), targets.iter().cloned().collect()));
        }
        for (prop, kept) in emptied {
            if let Some(by_target) = p.link_citations.0.iter_mut().find(|(k, _)| *k == prop) {
                by_target.1.0.retain(|(t, _)| kept.contains(t));
            }
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_slices_count_a_negative_end_from_the_end() {
        let text: Vec<char> = "abcdef".chars().collect();
        assert_eq!(py_slice(&text, 0, -2), &text[..4]);
        assert_eq!(py_slice(&text, 5, -2), &[] as &[char]);
        assert_eq!(py_slice(&text, 2, 99), &text[2..]);
        assert_eq!(py_slice(&text, 0, -99), &[] as &[char]);
    }

    #[test]
    fn a_ref_without_a_colon_has_no_label() {
        assert_eq!(label_of("0:a:b"), "a:b");
        assert_eq!(label_of("0:"), "");
    }
}
