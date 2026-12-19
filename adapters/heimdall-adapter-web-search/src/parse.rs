//! Pure parsing for `web_search` (04 §3 rule 2): a saved results page → [`WebSearchHit`] results,
//! and the text kept from a page read in read mode. Port of `web_search/parse.py`.

use std::sync::LazyLock;

use heimdall_adapter_sdk::browser_kit::{Selectors, extract_items};
use heimdall_adapter_sdk::pystr::{self, is_space};
use heimdall_adapter_sdk::revimg_kit::http_url;
use heimdall_core::AdapterError;
use heimdall_ftm::normalize::canonical_url;
use heimdall_ftm::pyurl::{SplitResult, parse_qsl, urlencode, urlsplit};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// `ENGINE`: the source the hits come from.
pub const ENGINE: &str = "duckduckgo";
const ENGINE_HOSTS: [&str; 1] = ["duckduckgo.com"];

/// One result of a web search, in the engine's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchHit {
    pub engine: String,
    pub query: String,
    /// From 1.
    pub rank: i64,
    /// pydantic's `HttpUrl`: the URL as it serialises it.
    pub url: String,
    /// 03 §3, so the same page found by other tools groups with it.
    pub canonical_url: String,
    pub title: Option<String>,
    pub snippet: Option<String>,
    /// The page's host.
    pub site_name: Option<String>,
    /// The captured results page this hit was parsed from.
    pub evidence_sha256: Option<String>,
}

/// A result page read in read mode: its visible text as text evidence, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPageText {
    pub rank: i64,
    /// The result's URL.
    pub url: String,
    /// Where the browser ended up.
    pub final_url: Option<String>,
    pub title: Option<String>,
    /// The text evidence item; None when the page wasn't read.
    pub text_sha256: Option<String>,
    pub chars: i64,
    pub truncated: bool,
    pub error: Option<String>,
}

impl WebPageText {
    /// A page that wasn't read, and why.
    pub fn skipped(rank: i64, url: &str, final_url: Option<String>, error: String) -> Self {
        Self {
            rank,
            url: url.to_owned(),
            final_url,
            title: None,
            text_sha256: None,
            chars: 0,
            truncated: false,
            error: Some(error),
        }
    }
}

/// `urlsplit` raised `ValueError` (brackets that don't pair or hold no IPv6 address, a host that
/// changes under NFKC). The reference lets it out of the run, which ends as `InternalError`.
fn value_error(url: &str) -> AdapterError {
    AdapterError::parse_error(format!("ValueError: urlsplit refused {}", pystr::repr(url)))
}

/// `urlsplit(url)`, its `ValueError` as an error.
pub fn split(url: &str) -> Result<SplitResult, AdapterError> {
    urlsplit(url).map_err(|_| value_error(url))
}

/// `urlsplit(url).hostname`.
pub fn hostname(url: &str) -> Result<Option<String>, AdapterError> {
    Ok(split(url)?.hostname())
}

/// `search_url`: the results page for `query`; `region` is the engine's region code, e.g. "de-de".
pub fn search_url(base: &str, query: &str, region: Option<&str>) -> String {
    let mut params = vec![("q".to_owned(), query.to_owned())];
    if let Some(region) = region.filter(|r| !r.is_empty()) {
        params.push(("kl".to_owned(), region.to_owned()));
    }
    let base = base.split_once('?').map_or(base, |(b, _)| b);
    format!("{base}?{}", urlencode(&params))
}

fn is_engine(host: &str) -> bool {
    ENGINE_HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// `target_url`: the page a result link leads to. The engine wraps links in its own redirect
/// (`//duckduckgo.com/l/?uddg=<url>`); adverts go through `/y.js` and are dropped.
pub fn target_url(href: Option<&str>) -> Result<Option<String>, AdapterError> {
    let Some(href) = href.filter(|h| !h.is_empty()) else { return Ok(None) };
    let parts = split(href)?;
    let Some(host) = parts.hostname().filter(|_| matches!(parts.scheme.as_str(), "http" | "https")) else {
        return Ok(None);
    };
    if !is_engine(&host.to_lowercase()) {
        return Ok(Some(href.to_owned()));
    }
    if parts.path.trim_end_matches('/') != "/l" {
        return Ok(None); // an advert or one of the engine's own pages
    }
    // `parse_qs(query).get("uddg", [""])[0]`: parse_qs leaves out blank values.
    let wrapped = parse_qsl(&parts.query)
        .into_iter()
        .find(|(name, value)| name == "uddg" && !value.is_empty())
        .map(|(_, value)| value)
        .unwrap_or_default();
    let inner = split(&wrapped)?;
    if !matches!(inner.scheme.as_str(), "http" | "https") || inner.hostname().is_none() {
        return Ok(None);
    }
    Ok(Some(wrapped))
}

/// `parse_results`: hits in page order, each page once. Adverts and rows without a usable link are
/// skipped.
pub fn parse_results(
    html: &str,
    sel: &Selectors,
    query: &str,
    base_url: &str,
    evidence_sha256: Option<&str>,
    max_results: usize,
) -> Result<Vec<WebSearchHit>, AdapterError> {
    let rows = extract_items(html, sel.at_str("results.item")?, sel.at("results.fields")?, base_url)?;
    let mut hits: Vec<WebSearchHit> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for row in rows {
        let Some(url) = target_url(row.get("href"))? else { continue };
        let canonical = canonical_url(&url);
        if seen.contains(&canonical) {
            continue;
        }
        let site_name = split(&url)?.hostname().map(|h| h.to_lowercase()).filter(|h| !h.is_empty());
        // `WebSearchHit(url=url, …)`: a URL pydantic refuses skips the row.
        let Ok(valid) = http_url(&url) else { continue };
        seen.push(canonical.clone());
        hits.push(WebSearchHit {
            engine: ENGINE.to_owned(),
            query: query.to_owned(),
            rank: i64::try_from(hits.len()).unwrap_or(i64::MAX) + 1,
            url: valid,
            canonical_url: canonical,
            title: row.get("title").map(str::to_owned),
            snippet: row.get("snippet").map(str::to_owned),
            site_name,
            evidence_sha256: evidence_sha256.map(str::to_owned),
        });
        if hits.len() >= max_results {
            break;
        }
    }
    Ok(hits)
}

/// Python's `text[:n]` for any `n`, negative counting from the end.
fn py_slice_to(text: &str, n: i64) -> &str {
    let len = i64::try_from(pystr::len(text)).unwrap_or(i64::MAX);
    let end = if n < 0 { (len + n).max(0) } else { n.min(len) };
    pystr::prefix(text, usize::try_from(end).unwrap_or(0))
}

/// `page_text`: the text kept from a read page: its title on the first line, then the visible text
/// with trailing spaces and runs of blank lines removed, cut at `max_chars`. Returns (text, was
/// cut); the text is empty when the page shows none.
pub fn page_text(title: Option<&str>, body: &str, max_chars: i64) -> (String, bool) {
    static TRAILING: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new("[ \t\u{a0}]+\n").unwrap()
    });
    static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new("\n{3,}").unwrap()
    });
    let body = body.replace("\r\n", "\n");
    let trailing = TRAILING.replace_all(&body, "\n");
    let tidy = BLANK_LINES.replace_all(&trailing, "\n\n");
    let visible = pystr::strip(&tidy);
    if visible.is_empty() {
        return (String::new(), false);
    }
    let head =
        title.unwrap_or_default().split(is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let text = if !head.is_empty() && !visible.starts_with(&head) {
        format!("{head}\n\n{visible}")
    } else {
        visible.to_owned()
    };
    let cut = i64::try_from(pystr::len(&text)).unwrap_or(i64::MAX) > max_chars;
    let kept = if cut { py_slice_to(&text, max_chars).trim_end_matches(is_space) } else { text.as_str() };
    (format!("{kept}\n"), cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_urls() {
        assert_eq!(
            search_url("https://html.duckduckgo.com/html/", "a b&c", Some("de-de")),
            "https://html.duckduckgo.com/html/?q=a+b%26c&kl=de-de"
        );
        assert_eq!(search_url("https://h/x?y=1", "é", None), "https://h/x?q=%C3%A9");
    }

    #[test]
    fn target_urls() {
        let wrapped = "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fa%3Fb%3D1%26c%3D2&rut=abc";
        assert_eq!(target_url(Some(wrapped)).unwrap().as_deref(), Some("https://example.org/a?b=1&c=2"));
        assert_eq!(
            target_url(Some("https://example.org/page")).unwrap().as_deref(),
            Some("https://example.org/page")
        );
        assert_eq!(target_url(Some("https://duckduckgo.com/y.js?ad_domain=example.com")).unwrap(), None);
        assert_eq!(target_url(Some("https://duckduckgo.com/l/?uddg=javascript%3Aalert(1)")).unwrap(), None);
        assert_eq!(target_url(Some("https://duckduckgo.com/l/?rut=abc")).unwrap(), None);
        assert_eq!(target_url(Some("javascript:void(0)")).unwrap(), None);
        assert_eq!(target_url(None).unwrap(), None);
        assert!(target_url(Some("http://[abc/")).is_err());
    }

    #[test]
    fn page_texts() {
        let (text, cut) = page_text(Some("A  title"), "line one   \r\n\n\n\n\nline two\n", 1000);
        assert_eq!(text, "A title\n\nline one\n\nline two\n");
        assert!(!cut);
        assert_eq!(page_text(Some("Same"), "Same\nbody", 1000).0, "Same\nbody\n");
        assert_eq!(page_text(Some("T"), "  \n ", 1000), (String::new(), false));
        assert_eq!(page_text(None, &"x".repeat(50), 10), (format!("{}\n", "x".repeat(10)), true));
        assert_eq!(page_text(None, "abcdef", -2), ("abcd\n".to_owned(), true));
    }
}
