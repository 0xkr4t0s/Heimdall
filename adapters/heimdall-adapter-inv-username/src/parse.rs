//! Pure parsing for `inv_username` (INV-001, INV-002): tool output to account hits, no I/O. Port of
//! `backend/heimdall/adapters/inv_username/parse.py`.
//!
//! Maigret's `-J simple` report is a JSON object of claimed sites; Sherlock's `--csv` report has one
//! row per site checked. Both tools print one line per site to stdout, which only feeds progress and
//! the "did the route work at all" check: the hits always come from the reports kept as evidence.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use heimdall_adapter_sdk::pyjson::{self, DumpOptions, PyJson};
use heimdall_adapter_sdk::pystr;
use regex::Regex;
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::csv;

/// An exception the reference doesn't catch: the run ends as an internal error. The panic text is
/// `<Python exception type>: <message>`, which the parity tests compare by type.
pub fn uncaught(exception: &str, message: &str) -> ! {
    panic!("{exception}: {message}")
}

/// The two tools, in the reference's `TOOLS` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Maigret,
    Sherlock,
}

impl Tool {
    pub const ALL: [Tool; 2] = [Tool::Maigret, Tool::Sherlock];

    pub const fn as_str(self) -> &'static str {
        match self {
            Tool::Maigret => "maigret",
            Tool::Sherlock => "sherlock",
        }
    }
}

/// Profile fields Maigret parses (socid_extractor key names) and what they mean for the account.
pub const NAME_KEYS: [&str; 4] = ["fullname", "name", "full_name", "display_name"];
pub const BIO_KEYS: [&str; 3] = ["bio", "description", "about"];
pub const LOCATION_KEYS: [&str; 2] = ["location", "city"];
pub const AVATAR_KEYS: [&str; 5] = ["image", "avatar", "image_url", "avatar_url", "photo"];
pub const CREATED_KEYS: [&str; 2] = ["created_at", "registered_at"];
const NOT_FIELDS: [&str; 2] = ["_extractor", "username"];

#[allow(clippy::expect_used)] // constant patterns; the tests compile them
static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-9;]*[A-Za-z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("valid regex")
});
#[allow(clippy::expect_used)]
static SITE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[(?P<mark>\+\+|\+|-|\?)\] (?P<site>[^:\[\]]+?)(?: \[[^\]]*\])?: (?P<text>.*)$")
        .expect("valid regex")
});
#[allow(clippy::expect_used)]
static TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Starting a search on top (\d+) sites").expect("valid regex"));

/// Sherlock's site names that Maigret spells differently: Sherlock's name to Maigret's
/// (`platforms.json`, a copy of the reference's).
pub const PLATFORMS_JSON: &str = include_str!("../platforms.json");

pub static PLATFORM_ALIASES: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the tests read it
    serde_json::from_str(PLATFORMS_JSON).expect("platforms.json is an object of names")
});

/// A `dict[str, str]` in insertion order, written as a JSON object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrderedMap(pub Vec<(String, String)>);

impl OrderedMap {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// `d[key] = value`: a new key goes last, an old one keeps its place.
    pub fn insert(&mut self, key: String, value: String) {
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key, value)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

impl Serialize for OrderedMap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// Each tool's profile URL, in insertion order (`dict[Tool, str]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolUrls(pub Vec<(Tool, String)>);

impl ToolUrls {
    pub fn get(&self, tool: Tool) -> Option<&str> {
        self.0.iter().find(|(t, _)| *t == tool).map(|(_, v)| v.as_str())
    }

    pub fn one(tool: Tool, url: &str) -> Self {
        Self(vec![(tool, url.to_owned())])
    }
}

impl Serialize for ToolUrls {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k.as_str(), v)?;
        }
        map.end()
    }
}

/// One account on one platform, merged across the tools that found it (INV-001). Fields in the
/// reference model's order, as `model_dump` writes them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccountHit {
    /// Maigret's site name where Maigret knows the site (`platforms.json`).
    pub platform: String,
    /// The identifier searched, as given.
    pub username: String,
    /// Maigret identifier type (`username`, `vk_id`, ...).
    pub id_type: String,
    /// Maigret's, when both tools found it.
    pub profile_url: String,
    pub profile_urls: ToolUrls,
    pub found_by: Vec<Tool>,
    /// The identifier whose search found it.
    pub searched: String,
    /// 0 = the operator's username, 1+ = found by recursion (INV-002).
    pub depth: i64,
    pub tags: Vec<String>,
    /// Every profile field Maigret parsed, as it reported them.
    pub fields: OrderedMap,
    pub name: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub avatar_url: Option<String>,
    pub created_at: Option<String>,
    pub links: Vec<String>,
    /// Identifiers on the profile and their Maigret id type.
    pub discovered: OrderedMap,
    pub entity_id: Option<String>,
    /// Tool name to the sha256 of its report.
    pub evidence: OrderedMap,
}

impl AccountHit {
    /// A hit with the model's defaults.
    pub fn new(
        platform: &str,
        username: &str,
        profile_url: &str,
        tool: Tool,
        searched: &str,
        depth: i64,
    ) -> Self {
        Self {
            platform: platform.to_owned(),
            username: username.to_owned(),
            id_type: "username".to_owned(),
            profile_url: profile_url.to_owned(),
            profile_urls: ToolUrls::one(tool, profile_url),
            found_by: vec![tool],
            searched: searched.to_owned(),
            depth,
            tags: Vec::new(),
            fields: OrderedMap::default(),
            name: None,
            bio: None,
            location: None,
            avatar_url: None,
            created_at: None,
            links: Vec::new(),
            discovered: OrderedMap::default(),
            entity_id: None,
            evidence: OrderedMap::default(),
        }
    }
}

/// `int(text)` of the digits `\d+` matched: the value as decimal digits without leading zeros, and
/// as the nearest float. More than 4300 digits is Python's `ValueError`.
#[derive(Debug, Clone, PartialEq)]
pub struct Total {
    pub digits: String,
    pub value: f64,
}

/// What a tool's stdout says about one search: sites checked, failed and found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SiteLines {
    pub total: Option<Total>,
    pub checked: u64,
    pub errors: u64,
    pub found: u64,
    pub error_samples: Vec<String>,
}

impl SiteLines {
    pub fn error_ratio(&self) -> f64 {
        if self.checked == 0 { 0.0 } else { self.errors as f64 / self.checked as f64 }
    }

    /// `bool(lines.total)`: set and not 0.
    pub fn total_truthy(&self) -> bool {
        self.total.as_ref().is_some_and(|t| t.digits != "0")
    }
}

/// The message `check_username` refuses with.
pub const USERNAME_MESSAGE: &str = "a username has 1 to 100 characters, without spaces, #, {, }, / or \\";

/// `_BAD`: `[\s\x00-\x1f\x7f#{}/\\]`.
fn bad_char(c: char) -> bool {
    pystr::is_space(c) || c <= '\x1f' || matches!(c, '\x7f' | '#' | '{' | '}' | '/' | '\\')
}

/// The username as the tools get it: trimmed, a leading `@` dropped, and refused when it holds
/// characters that the tools treat specially (`#`, `{}`, path separators), whitespace or control
/// characters.
pub fn check_username(value: &str) -> Result<String, &'static str> {
    let trimmed = pystr::strip(value);
    let name = pystr::strip(trimmed.strip_prefix('@').unwrap_or(trimmed));
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(bad_char) {
        return Err(USERNAME_MESSAGE);
    }
    Ok(name.to_owned())
}

/// A stdout line without colour codes or the carriage-return redraws.
pub fn clean_line(raw: &str) -> String {
    let last = raw.rsplit('\r').next().unwrap_or(raw);
    pystr::strip(&ANSI.replace_all(last, "")).to_owned()
}

/// `int()` of a run of Unicode decimal digits.
fn total_of(digits: &str) -> Total {
    let ascii: String = digits
        .chars()
        .map(|c| pystr::digit_value(c).and_then(|d| char::from_digit(d, 10)).unwrap_or(c))
        .collect();
    if ascii.len() > 4300 {
        uncaught(
            "ValueError",
            &format!(
                "Exceeds the limit (4300 digits) for integer string conversion: value has {} digits; use \
                 sys.set_int_max_str_digits() to increase the limit",
                ascii.len()
            ),
        );
    }
    let trimmed = ascii.trim_start_matches('0');
    let digits = if trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() };
    let value = digits.parse::<f64>().unwrap_or(f64::INFINITY);
    Total { digits, value }
}

/// Count one stdout line of Maigret (`--print-not-found --print-errors`) or Sherlock
/// (`--print-all`): `[+] Site: url` found, `[-] Site: Not found!` not, `[?] Site: <error>` (Maigret)
/// or `[-] Site: <error>` (Sherlock) failed.
pub fn site_line(line: &str, lines: &mut SiteLines) {
    if let Some(m) = TOTAL.captures(line) {
        lines.total = Some(total_of(&m[1]));
        return;
    }
    let Some(m) = SITE_LINE.captures(line) else { return };
    let mark = &m["mark"];
    let text = pystr::strip(&m["text"]);
    lines.checked += 1;
    if mark == "+" || mark == "++" || text.starts_with("http://") || text.starts_with("https://") {
        lines.found += 1;
    } else if mark == "?" || !not_found(text) {
        lines.errors += 1;
        if lines.error_samples.len() < 5 {
            let sample = format!("{}: {text}", &m["site"]);
            lines.error_samples.push(sample.chars().take(200).collect());
        }
    }
}

fn not_found(text: &str) -> bool {
    let lower = text.to_lowercase();
    let t = pystr::strip(lower.trim_end_matches('!'));
    t == "not found" || t == "illegal username format for this site"
}

/// `str.isalnum()` for one character: a letter (`L*`) or a number (`N*`).
pub fn is_alnum(c: char) -> bool {
    matches!(c.general_category_group(), GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number)
}

/// A Python `AttributeError` for `value.get` / `value.items` on something that is not a dict.
fn no_attribute(value: &PyJson, attribute: &str) -> ! {
    uncaught("AttributeError", &format!("'{}' object has no attribute '{attribute}'", value.type_name()))
}

/// `value or {}` followed by `.get(key)`.
fn dict_get<'a>(value: &'a PyJson, key: &str) -> Option<&'a PyJson> {
    if !value.truthy() {
        return None;
    }
    match value {
        PyJson::Dict(_) => value.get(key),
        other => no_attribute(other, "get"),
    }
}

/// `(value or {}).items()`.
fn dict_items(value: Option<&PyJson>) -> &[(pyjson::PyStr, PyJson)] {
    match value {
        None => &[],
        Some(v) if !v.truthy() => &[],
        Some(PyJson::Dict(pairs)) => pairs,
        Some(other) => no_attribute(other, "items"),
    }
}

/// `list(value or [])`, a `TypeError` where Python can't iterate it.
fn iterate(value: Option<&PyJson>) -> Vec<PyJson> {
    match value {
        None => Vec::new(),
        Some(v) => v.iterate_or_empty().unwrap_or_else(|m| uncaught("TypeError", &m)),
    }
}

/// `x or y` on two optional values.
fn or<'a>(a: Option<&'a PyJson>, b: Option<&'a PyJson>) -> Option<&'a PyJson> {
    match a {
        Some(v) if v.truthy() => Some(v),
        _ => b,
    }
}

/// `_text(value)`: a string as it is, anything else as `json.dumps(value, ensure_ascii=False)`.
fn text(value: &PyJson) -> String {
    match value {
        PyJson::Str(s) => s.as_str().to_owned(),
        other => pyjson::dumps(other, &DumpOptions { ensure_ascii: false, ..DumpOptions::default() }),
    }
}

fn starts_http(text: &str) -> bool {
    text.starts_with("http://") || text.starts_with("https://")
}

/// `_is_url(value)`: a string starting `http://` or `https://`, without a space.
pub fn is_url(value: Option<&str>) -> bool {
    value.is_some_and(|v| starts_http(v) && !v.contains(' '))
}

fn pick(fields: &OrderedMap, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| fields.get(k).filter(|v| !v.is_empty()).map(str::to_owned))
}

/// Claimed sites from a Maigret `-J simple` report. "Similar" matches (a site search that found a
/// name like it) are dropped: they aren't this username's accounts.
pub fn maigret_hits(
    report: &[(pyjson::PyStr, PyJson)],
    searched: &str,
    id_type: &str,
    depth: i64,
) -> Vec<AccountHit> {
    let empty = PyJson::Dict(Vec::new());
    let mut hits = Vec::new();
    for (site, data) in report {
        if !matches!(data, PyJson::Dict(_)) || data.get("is_similar").is_some_and(PyJson::truthy) {
            continue;
        }
        let status = or(data.get("status"), Some(&empty)).unwrap_or(&empty);
        let claimed = matches!(dict_get(status, "status"), Some(PyJson::Str(s)) if *s == "Claimed");
        if !claimed {
            continue;
        }
        let url = or(data.get("url_user"), dict_get(status, "url"))
            .filter(|v| v.truthy())
            .map(PyJson::py_str)
            .unwrap_or_default();
        if !starts_http(&url) {
            continue;
        }
        let mut ids = OrderedMap::default();
        for (k, v) in dict_items(dict_get(status, "ids")) {
            ids.insert(k.as_str().to_owned(), text(v));
        }
        let mut fields = OrderedMap::default();
        for (k, v) in ids.iter() {
            if !NOT_FIELDS.contains(&k) && !v.is_empty() {
                fields.insert(k.to_owned(), v.to_owned());
            }
        }
        let mut links: Vec<String> = iterate(data.get("ids_links"))
            .iter()
            .filter(|u| is_url(u.as_str()))
            .map(PyJson::py_str)
            .collect();
        if is_url(fields.get("website"))
            && let Some(site) = fields.get("website")
        {
            links.push(site.to_owned());
        }
        let mut discovered = OrderedMap::default();
        for (k, v) in dict_items(data.get("ids_usernames")) {
            if let PyJson::Str(v) = v {
                discovered.insert(k.as_str().to_owned(), v.as_str().to_owned());
            }
        }
        let username = match data.get("username") {
            Some(v) if v.truthy() => v.py_str(),
            _ => searched.to_owned(),
        };
        let tags = iterate(dict_get(status, "tags")).iter().map(PyJson::py_str).collect();
        let mut unique: Vec<String> = Vec::new();
        for link in links {
            if !unique.contains(&link) {
                unique.push(link);
            }
        }
        let mut hit = AccountHit::new(site.as_str(), &username, &url, Tool::Maigret, searched, depth);
        hit.id_type = id_type.to_owned();
        hit.tags = tags;
        hit.name = pick(&fields, &NAME_KEYS);
        hit.bio = pick(&fields, &BIO_KEYS);
        hit.location = pick(&fields, &LOCATION_KEYS);
        hit.avatar_url =
            AVATAR_KEYS.iter().find_map(|k| fields.get(k).filter(|v| is_url(Some(v))).map(str::to_owned));
        hit.created_at = pick(&fields, &CREATED_KEYS);
        hit.fields = fields;
        hit.links = unique;
        hit.discovered = discovered;
        hits.push(hit);
    }
    hits
}

/// `(row.get(key) or default).strip()`.
fn cell(row: &csv::DictRow, key: &str, default: &str) -> String {
    let value = match row.get(key) {
        Some(v) if !v.is_empty() => v,
        _ => default,
    };
    pystr::strip(value).to_owned()
}

/// Claimed rows from a Sherlock `--csv --print-all` report, plus its counts per status. A report
/// the `csv` module refuses raises `csv.Error`, which the reference doesn't catch.
pub fn sherlock_hits(text: &str, searched: &str, depth: i64) -> (Vec<AccountHit>, SiteLines) {
    let rows = csv::dict_rows(text).unwrap_or_else(|e| uncaught("Error", &e));
    let mut hits = Vec::new();
    let mut counts = SiteLines::default();
    for row in &rows {
        let exists = cell(row, "exists", "");
        counts.checked += 1;
        if exists == "Unknown" || exists == "WAF" {
            counts.errors += 1;
            continue;
        }
        let url = cell(row, "url_user", "");
        if exists != "Claimed" || !starts_http(&url) {
            continue;
        }
        counts.found += 1;
        let name = cell(row, "name", "");
        let platform = PLATFORM_ALIASES.get(&name).cloned().unwrap_or_else(|| name.clone());
        let username = cell(row, "username", searched);
        hits.push(AccountHit::new(&platform, &username, &url, Tool::Sherlock, searched, depth));
    }
    (hits, counts)
}

/// `str.lower()`.
pub fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// Hits are the same account when platform and username match, ignoring case (03 §3).
pub fn hit_key(hit: &AccountHit) -> (String, String) {
    (lower(pystr::strip(&hit.platform)), lower(pystr::strip(&hit.username)))
}

/// One hit per platform and username. Maigret's parsed fields win (04 §6); the tools and profile
/// URLs add up. Order: as first found.
pub fn merge(hits: &[AccountHit]) -> Vec<AccountHit> {
    let mut merged: Vec<((String, String), AccountHit)> = Vec::new();
    for hit in hits {
        let key = hit_key(hit);
        let Some(slot) = merged.iter_mut().find(|(k, _)| *k == key) else {
            merged.push((key, hit.clone()));
            continue;
        };
        let mut other = hit.clone();
        if hit.found_by.contains(&Tool::Maigret) && !slot.1.found_by.contains(&Tool::Maigret) {
            std::mem::swap(&mut slot.1, &mut other);
        }
        let have = &mut slot.1;
        have.found_by = Tool::ALL
            .into_iter()
            .filter(|t| have.found_by.contains(t) || other.found_by.contains(t))
            .collect();
        // `{**hit.profile_urls, **have.profile_urls}`.
        let mut urls = other.profile_urls.0.clone();
        for (tool, url) in &have.profile_urls.0 {
            match urls.iter_mut().find(|(t, _)| t == tool) {
                Some(entry) => entry.1 = url.clone(),
                None => urls.push((*tool, url.clone())),
            }
        }
        have.profile_urls = ToolUrls(urls);
        for tag in other.tags {
            if !have.tags.contains(&tag) {
                have.tags.push(tag);
            }
        }
        let mut seen: Vec<String> = Vec::new();
        for tag in std::mem::take(&mut have.tags) {
            if !seen.contains(&tag) {
                seen.push(tag);
            }
        }
        have.tags = seen;
    }
    merged.into_iter().map(|(_, h)| h).collect()
}

/// A line of Maigret's `--input-file`: always typed, so a value with a colon stays whole.
pub fn maigret_input_line(value: &str, id_type: &str) -> String {
    format!("{id_type}:{value}")
}
