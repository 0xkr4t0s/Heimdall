//! Pure parsing for `revimg_google_lens` (04 §3 rule 2): the "Exact matches" page → matches. Port of
//! `revimg_google_lens/parse.py`.
//!
//! Google hides each result's destination behind `/goto?url=<token>`; the adapter resolves those (a
//! redirect) and builds the hits with [`to_hit`].

use std::sync::LazyLock;

use heimdall_adapter_sdk::browser_kit::{Selectors, extract_items};
use heimdall_adapter_sdk::css::SelectorList;
use heimdall_adapter_sdk::html::{Document, Kind};
use heimdall_adapter_sdk::pystr::{self, SPACE_CLASS, strip};
use heimdall_adapter_sdk::pyurl::urljoin;
use heimdall_adapter_sdk::revimg_kit::{HitFields, MakeHitError, RevImgHit, parse_size};
use heimdall_adapter_sdk::{AdapterError, ErrorClass};
use heimdall_geoint_types::datetime::PyDateTime;
use regex::Regex;
use serde_json::{Map, Value};
use time::{Date, Month, OffsetDateTime, Time};

pub const ENGINE: &str = "google_lens";

const MONTHS: [&str; 12] =
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// `3 Nov 2024`, `15 Sept 2026`.
static DAY_MONTH_YEAR: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(&format!(r"^(\d{{1,2}}){SPACE_CLASS}+([A-Za-z]+)\.?{SPACE_CLASS}+(\d{{4}})$")).unwrap()
});
/// `Nov 3, 2024`.
static MONTH_DAY_YEAR: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(&format!(r"^([A-Za-z]+)\.?{SPACE_CLASS}+(\d{{1,2}}),{SPACE_CLASS}+(\d{{4}})$")).unwrap()
});

/// One match on the "Exact matches" page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactMatch {
    /// Absolute `https://www.google.com/goto?url=…` link; resolves to the page.
    pub goto: String,
    pub page_title: Option<String>,
    pub site_name: Option<String>,
    /// The date Google shows next to the match (midnight UTC).
    pub published: Option<PyDateTime>,
    pub width: Option<u64>,
    pub height: Option<u64>,
}

/// An exception the reference raises and doesn't catch: `ValueError` from `urljoin` or `urlsplit`,
/// pydantic's `ValidationError`. The run ends as an internal error with `"<type>: <message>"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncaught {
    pub exception: &'static str,
    pub message: String,
}

impl Uncaught {
    /// Ends the run as the reference's uncaught exception does: the job runner records a panic as
    /// `InternalError` with the panic's text.
    pub fn raise(&self) -> ! {
        panic!("{}: {}", self.exception, self.message)
    }
}

/// What [`parse_exact`] can raise.
#[derive(Debug, Clone, PartialEq)]
pub enum ParseFailure {
    Uncaught(Uncaught),
    /// A `selectors.yaml` problem (`NotConfigured`).
    Adapter(AdapterError),
}

/// `parse_date`: the date Google shows, `3 Nov 2024` or `Nov 3, 2024` (a month's first three
/// letters, any case); None for anything else or a day the calendar doesn't have.
pub fn parse_date(text: &str) -> Option<PyDateTime> {
    let text = strip(text);
    for (pattern, (d, m, y)) in [(&*DAY_MONTH_YEAR, (1, 2, 3)), (&*MONTH_DAY_YEAR, (2, 1, 3))] {
        let Some(caps) = pattern.captures(text) else { continue };
        let name = caps[m].get(..3).unwrap_or(&caps[m]).to_ascii_lowercase();
        let Some(month) = MONTHS.iter().position(|n| *n == name) else { continue };
        // `datetime(year, month, day)`; a ValueError reads as no date.
        let year = pystr::parse_digits(&caps[y]).and_then(|v| i32::try_from(v).ok())?;
        let day = pystr::parse_digits(&caps[d]).and_then(|v| u8::try_from(v).ok())?;
        if year < 1 {
            return None;
        }
        let month = Month::try_from(u8::try_from(month + 1).ok()?).ok()?;
        let date = Date::from_calendar_date(year, month, day).ok()?;
        return Some(PyDateTime::from_offset(date.with_time(Time::MIDNIGHT).assume_utc()));
    }
    None
}

fn selector(sel: &Selectors, path: &str) -> Result<(String, SelectorList), ParseFailure> {
    let text = sel.at_str(path).map_err(ParseFailure::Adapter)?.to_owned();
    let list = SelectorList::parse(&text)
        .map_err(|e| ParseFailure::Adapter(AdapterError::not_configured(e.to_string())))?;
    Ok((text, list))
}

/// `node.text(deep=False)`: the node's own text children, joined.
fn own_text(doc: &Document, id: usize) -> String {
    doc.nodes[id]
        .children
        .iter()
        .filter_map(|c| match &doc.nodes[*c].kind {
            Kind::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// `parse_exact`: the matches of a saved "Exact matches" page, in page order, at most
/// `max_results`. Items without a `/goto` link are skipped. The site name is the item's last line
/// of text when that is neither a date or size, the title, nor `·`.
pub fn parse_exact(
    html: &str,
    sel: &Selectors,
    base_url: &str,
    max_results: usize,
) -> Result<Vec<ExactMatch>, ParseFailure> {
    let (item, items) = selector(sel, "results.item")?;
    let fields = sel.at("results.fields").map_err(ParseFailure::Adapter)?;
    let rows = match extract_items(html, &item, fields, base_url) {
        Ok(rows) => rows,
        // The SDK reports `urljoin`'s ValueError as ParseError; the reference raises it.
        Err(e) if e.class == ErrorClass::ParseError => {
            return Err(ParseFailure::Uncaught(Uncaught { exception: "ValueError", message: e.message }));
        }
        Err(e) => return Err(ParseFailure::Adapter(e)),
    };
    let (_, meta_sel) = selector(sel, "results.meta")?;
    #[allow(clippy::unwrap_used)] // a constant selector
    let all = SelectorList::parse("*").unwrap();
    let doc = Document::parse(html);
    let nodes = doc.select(doc.root(), &items);
    let mut matches = Vec::new();
    for (row, node) in rows.iter().zip(nodes) {
        let Some(goto) = row.get("goto").filter(|g| !g.is_empty()) else { continue };
        let meta: Vec<String> = doc
            .select(node, &meta_sel)
            .into_iter()
            .map(|s| strip(&doc.text(s, "")).to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let published = meta.iter().find_map(|m| parse_date(m));
        let (width, height) = meta
            .iter()
            .map(|m| parse_size(Some(&m.replace(',', ""))))
            .find(|(w, _)| w.is_some_and(|w| w != 0))
            .unwrap_or((None, None));
        let page_title = row.get("page_title").map(str::to_owned);
        let leaves: Vec<String> = doc
            .select(node, &all)
            .into_iter()
            .map(|n| strip(&own_text(&doc, n)).to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let site_name = leaves.last().filter(|last| {
            !meta.contains(last) && page_title.as_ref() != Some(*last) && last.as_str() != "·"
        });
        let goto = urljoin(base_url, goto)
            .map_err(|message| ParseFailure::Uncaught(Uncaught { exception: "ValueError", message }))?;
        matches.push(ExactMatch {
            goto,
            page_title,
            site_name: site_name.cloned(),
            published,
            width,
            height,
        });
        if matches.len() >= max_results {
            break;
        }
    }
    Ok(matches)
}

/// `to_hit`: an exact match as a `RevImgHit`, once its page is known.
pub fn to_hit(
    m: &ExactMatch,
    page_url: &str,
    rank: i64,
    frame_sha256: &str,
    evidence_sha256: Option<&str>,
) -> Result<RevImgHit, MakeHitError> {
    let mut extra = Map::new();
    if let Some(sha) = evidence_sha256.filter(|s| !s.is_empty()) {
        extra.insert("evidence_sha256".to_owned(), Value::String(sha.to_owned()));
    }
    RevImgHit::make(HitFields {
        engine: ENGINE.to_owned(),
        frame_sha256: frame_sha256.to_owned(),
        rank,
        page_url: page_url.to_owned(),
        page_title: m.page_title.clone(),
        site_name: m.site_name.clone(),
        match_type: Some("exact".to_owned()), // the "Exact matches" tab
        first_seen: m.published,
        width: m.width,
        height: m.height,
        extra,
        ..HitFields::default()
    })
}

/// The redirect statuses `resolve` reads a `Location` from.
pub const REDIRECTS: [u16; 5] = [301, 302, 303, 307, 308];

/// `resolve`'s verdict on the answer to a `/goto` link: the page it points to, when the answer is a
/// redirect to an absolute http(s) URL.
pub fn resolved_url(status: u16, location: Option<&str>) -> Option<String> {
    let location = location.unwrap_or("");
    (REDIRECTS.contains(&status) && (location.starts_with("http://") || location.starts_with("https://")))
        .then(|| location.to_owned())
}

/// A date as the reference's `datetime.isoformat()` writes a midnight-UTC date (fixtures).
pub fn isoformat(d: &PyDateTime) -> String {
    let at: OffsetDateTime = d.utc();
    format!("{:04}-{:02}-{:02}T00:00:00+00:00", at.year(), u8::from(at.month()), at.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u8, d: u8) -> Option<PyDateTime> {
        let date = Date::from_calendar_date(y, Month::try_from(m).unwrap(), d).unwrap();
        Some(PyDateTime::from_offset(date.with_time(Time::MIDNIGHT).assume_utc()))
    }

    // `test_dates_google_shows`.
    #[test]
    fn dates_google_shows() {
        assert_eq!(parse_date("3 Nov 2024"), date(2024, 11, 3));
        assert_eq!(parse_date("15 Sept 2026"), date(2026, 9, 15));
        assert_eq!(parse_date("26 June 2025"), date(2025, 6, 26));
        assert_eq!(parse_date("Nov 3, 2024"), date(2024, 11, 3));
        assert_eq!(parse_date("31 Feb 2024"), None);
        assert_eq!(parse_date("1,079x1,438"), None);
        assert_eq!(parse_date("2 days ago"), None);
    }

    #[test]
    fn redirects_resolve_only_to_absolute_web_urls() {
        assert_eq!(resolved_url(302, Some("https://a/")), Some("https://a/".to_owned()));
        assert_eq!(resolved_url(200, Some("https://a/")), None);
        assert_eq!(resolved_url(301, Some("/rel")), None);
        assert_eq!(resolved_url(308, None), None);
    }
}
