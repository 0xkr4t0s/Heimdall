//! The web pages that `revimg_*` and `web_search` calls found, each once (GEO-023, 13 §4.4).
//!
//! Every engine is a tool call of its own, so the same page comes back from several. They are put
//! together by canonical URL, as `heimdall-fusion` groups a search's hits (an adapter can't use that
//! crate, and there are no thumbnails here to compare), and pages more engines agree on come first.
//! The model sees them under a label (`W-1a2b3c4d`) and names that label when a page gives a lead.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use heimdall_adapter_sdk::{AdapterError, RunContext};
use heimdall_core::canonical::sha256_hex;
use heimdall_geoint_types::{ToolResult, ToolStatus};
use serde_json::{Map, Value};

use crate::text::{clip, one_line};

/// Whether a tool searches the open web, so its results are pages.
pub fn searches_web(tool: &str) -> bool {
    tool == "web_search" || tool.starts_with("revimg_")
}

/// One search that found a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub tool: String,
    /// The search terms; empty for a reverse image search.
    pub query: String,
    pub rank: i64,
    /// The engine says the page shows this very picture.
    pub exact: bool,
}

/// A page, with everything the searches said about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub label: String,
    pub canonical_url: String,
    pub url: String,
    pub title: String,
    pub site: String,
    pub snippets: Vec<String>,
    pub found: Vec<Found>,
    /// The captured results page that lists it.
    pub listing_sha256: Option<String>,
    /// The page's own text, when a search opened it.
    pub text_sha256: Option<String>,
    /// That text, read by [`read`].
    pub text: Option<String>,
    /// Found by a call the model hasn't seen the result of.
    pub fresh: bool,
}

/// Lower case, words only, one space between them: how a quote is looked for.
fn words(text: &str) -> String {
    let lower = text.to_lowercase();
    lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn holds(text: &str, quote: &str) -> bool {
    format!(" {} ", words(text)).contains(&format!(" {quote} "))
}

impl Page {
    /// The evidence that `quote` is on the page: its own text when the words are there, else the
    /// results page that shows them. `None` when neither says it.
    pub fn evidence(&self, quote: &str) -> Option<&str> {
        let quote = words(quote);
        if quote.is_empty() {
            return None;
        }
        if self.text.as_deref().is_some_and(|t| holds(t, &quote)) {
            return self.text_sha256.as_deref();
        }
        let listed = std::iter::once(&self.title).chain(&self.snippets).any(|t| holds(t, &quote));
        listed.then_some(self.listing_sha256.as_deref()).flatten()
    }

    fn engines(&self) -> usize {
        self.found.iter().map(|f| f.tool.as_str()).collect::<BTreeSet<_>>().len()
    }

    /// Most engines first, then the exact ones, then by the best rank.
    fn order(&self) -> (std::cmp::Reverse<usize>, bool, i64, &str) {
        let best = self.found.iter().map(|f| f.rank).min().unwrap_or(i64::MAX);
        (
            std::cmp::Reverse(self.engines()),
            !self.found.iter().any(|f| f.exact),
            best,
            self.canonical_url.as_str(),
        )
    }

    fn line(&self) -> String {
        let mut line = format!("- {} {:?}", self.label, one_line(&self.title, 200));
        if !self.site.is_empty() {
            let _ = write!(line, " ({})", one_line(&self.site, 100));
        }
        let _ = write!(line, " {}", clip(&self.url, 300));
        let by = |f: &Found| {
            let engine = f.tool.strip_prefix("revimg_").unwrap_or(&f.tool);
            let query =
                if f.query.is_empty() { String::new() } else { format!(" {:?}", one_line(&f.query, 100)) };
            let exact = if f.exact { ", the same picture" } else { "" };
            format!("{engine}{query} no. {}{exact}", f.rank)
        };
        let _ = write!(line, " | found by {}", self.found.iter().map(by).collect::<Vec<_>>().join("; "));
        for snippet in self.snippets.iter().take(3) {
            let _ = write!(line, "\n  says: {}", one_line(snippet, 500));
        }
        line
    }
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// Every page the calls found, best first. `older` are results the model has seen.
pub fn all(older: &[ToolResult], fresh: &[ToolResult]) -> Vec<Page> {
    let mut out: Vec<Page> = Vec::new();
    let calls = older.iter().map(|r| (r, false)).chain(fresh.iter().map(|r| (r, true)));
    for (call, is_fresh) in calls.filter(|(r, _)| searches_web(&r.tool) && r.status == ToolStatus::Succeeded)
    {
        let query = text(&call.input, "query");
        let mut listed: BTreeMap<String, usize> = BTreeMap::new(); // this call's URLs, to `out`
        for payload in call.results.iter().filter_map(|r| r.get("payload")?.as_object()) {
            // Read mode: the text of a page this same call listed before.
            if payload.contains_key("text_sha256") {
                let read = text(payload, "text_sha256");
                if let Some(at) = listed.get(text(payload, "url")).filter(|_| !read.is_empty()) {
                    out[*at].text_sha256 = Some(read.to_owned());
                }
                continue;
            }
            let canonical = text(payload, "canonical_url");
            if canonical.is_empty() {
                continue;
            }
            let url = Some(text(payload, "page_url")).filter(|u| !u.is_empty());
            let url = url.unwrap_or_else(|| text(payload, "url")).to_owned();
            let extra = payload.get("extra").and_then(Value::as_object);
            let listing = [Some(payload), extra].into_iter().flatten().map(|m| text(m, "evidence_sha256"));
            let listing = listing.into_iter().find(|s| !s.is_empty()).map(str::to_owned);
            let said = [text(payload, "snippet"), extra.map_or("", |e| text(e, "description"))];
            let title = [text(payload, "title"), text(payload, "page_title")];
            let title = title.into_iter().find(|t| !t.is_empty()).unwrap_or("");
            let at = out.iter().position(|p| p.canonical_url == canonical).unwrap_or_else(|| {
                out.push(Page {
                    label: format!("W-{}", &sha256_hex(canonical)[..8]),
                    canonical_url: canonical.to_owned(),
                    url: url.clone(),
                    title: String::new(),
                    site: String::new(),
                    snippets: Vec::new(),
                    found: Vec::new(),
                    listing_sha256: None,
                    text_sha256: None,
                    text: None,
                    fresh: false,
                });
                out.len() - 1
            });
            listed.insert(url, at);
            let page = &mut out[at];
            page.fresh |= is_fresh;
            if page.title.is_empty() {
                title.clone_into(&mut page.title);
            } else if !title.is_empty() && page.title != title && !page.snippets.iter().any(|s| s == title) {
                page.snippets.push(title.to_owned()); // another engine's title can name the place
            }
            if page.site.is_empty() {
                text(payload, "site_name").clone_into(&mut page.site);
            }
            for s in said.into_iter().filter(|s| !s.is_empty()) {
                if !page.snippets.iter().any(|have| have == s) {
                    page.snippets.push(s.to_owned());
                }
            }
            page.listing_sha256 = page.listing_sha256.take().or(listing);
            page.found.push(Found {
                tool: call.tool.clone(),
                query: query.to_owned(),
                rank: payload.get("rank").and_then(Value::as_i64).unwrap_or(i64::MAX),
                exact: text(payload, "match_type") == "exact",
            });
        }
    }
    out.sort_by(|a, b| a.order().cmp(&b.order()));
    out
}

/// Loads the text of the pages the model is about to see.
pub async fn read(ctx: &dyn RunContext, pages: &mut [Page]) -> Result<(), AdapterError> {
    for page in pages.iter_mut().filter(|p| p.fresh) {
        let Some(sha) = page.text_sha256.as_deref() else { continue };
        let Some(file) = ctx.read_evidence(sha).await? else { continue };
        if let Ok(raw) = tokio::fs::read(&file.path).await {
            page.text = Some(String::from_utf8_lossy(&raw).into_owned());
        }
    }
    Ok(())
}

/// The fresh pages as the prompt lists them, at most `max` of them and `chars` of each one's text.
pub fn listing(pages: &[Page], max: usize, chars: usize) -> Option<String> {
    let fresh: Vec<&Page> = pages.iter().filter(|p| p.fresh).collect();
    if fresh.is_empty() || max == 0 {
        return None;
    }
    let mut out = "Pages these searches found, each listed once:".to_owned();
    for page in fresh.iter().take(max) {
        let _ = write!(out, "\n{}", page.line());
        if let Some(text) = &page.text {
            let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let _ = write!(out, "\n  its text: {}", clip(&lines.join("\n    "), chars));
        }
    }
    if fresh.len() > max {
        let _ = write!(out, "\n({} more pages not shown)", fresh.len() - max);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: Option<&str>, title: &str) -> Page {
        Page {
            label: "W-1".to_owned(),
            canonical_url: "https://a.example/".to_owned(),
            url: "https://a.example/".to_owned(),
            title: title.to_owned(),
            site: String::new(),
            snippets: vec!["By the Łódź canal".to_owned()],
            found: Vec::new(),
            listing_sha256: Some("listing".to_owned()),
            text_sha256: text.map(|_| "text".to_owned()),
            text: text.map(str::to_owned),
            fresh: true,
        }
    }

    #[test]
    fn a_quote_is_found_by_its_words_and_never_inside_another_word() {
        let p = page(Some("The «Old Mill»,\n  Opole."), "Mills of Silesia");
        assert_eq!(p.evidence("old mill, opole"), Some("text"));
        assert_eq!(p.evidence("ŁÓDŹ canal"), Some("listing"));
        assert_eq!(p.evidence("mills of silesia"), Some("listing"));
        assert_eq!(p.evidence("Opol"), None);
        assert_eq!(p.evidence(" ?! "), None);
        assert_eq!(page(None, "x").evidence("Opole"), None);
    }

    #[test]
    fn the_list_stops_at_its_limits() {
        let pages = [page(Some(&"word ".repeat(500)), "One"), page(None, "Two")];
        let text = listing(&pages, 1, 100).unwrap();
        assert!(
            text.contains("\"One\"")
                && !text.contains("\"Two\"")
                && text.ends_with("(1 more pages not shown)")
        );
        assert!(text.chars().count() < 400, "{text}");
        assert_eq!(listing(&pages, 0, 100), None);
    }
}
