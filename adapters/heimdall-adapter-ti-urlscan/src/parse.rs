//! Pure parsing (04 §3 rule 2): an answer of urlscan's search → one [`WebsiteScan`] per past scan.

use heimdall_adapter_sdk::revimg_kit::http_url;
use heimdall_ftm::normalize;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The source the scans come from, as `HdWebResult.engines` names it.
pub const ENGINE: &str = "urlscan";

/// One past scan of a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsiteScan {
    /// From 1, newest scan first.
    pub rank: usize,
    pub scan_id: String,
    /// The scan's report on urlscan.io.
    pub report_url: String,
    /// The picture urlscan took; not fetched.
    pub screenshot_url: Option<String>,
    pub scanned_at: Option<String>,
    /// The address that was submitted.
    pub url: String,
    /// 03 §3, of `url`, so the same page found by other tools groups with it.
    pub canonical_url: String,
    /// The page the scan ended on, when it was redirected.
    pub final_url: String,
    pub title: Option<String>,
    /// The page's HTTP status.
    pub status: Option<i64>,
    /// The address the page was served from at that time.
    pub ip: Option<String>,
    /// As urlscan writes it, e.g. `AS15133`.
    pub asn: Option<String>,
    pub asn_org: Option<String>,
    /// Two-letter code of the IP address's country.
    pub country: Option<String>,
    pub server: Option<String>,
    /// `public`; `unlisted` or `private` only for scans of the key's own account.
    pub visibility: Option<String>,
    /// How it was submitted: `manual`, `api`, `automatic`…
    pub method: Option<String>,
    /// The feed it came from, e.g. `phishtank`.
    pub source: Option<String>,
    pub tags: Vec<String>,
    /// The captured answer that listed the scan.
    pub evidence_sha256: Option<String>,
}

/// A page of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    pub scans: Vec<WebsiteScan>,
    /// Entries the answer held, readable or not.
    pub listed: usize,
    /// Entries left out because they have no scan ID or web address.
    pub skipped: usize,
    /// All matching scans; exact up to 10,000.
    pub total: Option<i64>,
    /// Where the next page starts (`search_after`).
    pub next: Option<String>,
    /// How far back this account may search, when urlscan says that it is limited.
    pub limit_days: Option<i64>,
}

fn text(object: &Value, key: &str) -> Option<String> {
    let value = object.get(key)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// A whole number, written as one or as text.
fn whole(object: &Value, key: &str) -> Option<i64> {
    let value = object.get(key)?;
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// A scan ID goes into a link, so it must look like a UUID.
fn scan_id(entry: &Value) -> Option<String> {
    let id = text(&entry["task"], "uuid").or_else(|| text(entry, "_id"))?;
    (id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then_some(id)
}

fn web(object: &Value, key: &str) -> Option<String> {
    http_url(&text(object, key)?).ok()
}

fn scan(entry: &Value) -> Option<WebsiteScan> {
    let (task, page) = (&entry["task"], &entry["page"]);
    let scan_id = scan_id(entry)?;
    let submitted = web(task, "url");
    let ended = web(page, "url");
    let url = submitted.clone().or_else(|| ended.clone())?;
    Some(WebsiteScan {
        rank: 0,
        report_url: format!("https://urlscan.io/result/{scan_id}/"),
        screenshot_url: web(entry, "screenshot").filter(|u| u.starts_with("https://urlscan.io/")),
        scanned_at: text(task, "time"),
        canonical_url: normalize::canonical_url(&url),
        final_url: ended.unwrap_or_else(|| url.clone()),
        url,
        title: text(page, "title"),
        status: whole(page, "status"),
        ip: text(page, "ip").and_then(|ip| normalize::ip(&ip).ok()),
        asn: text(page, "asn"),
        asn_org: text(page, "asnname"),
        country: text(page, "country"),
        server: text(page, "server"),
        visibility: text(task, "visibility"),
        method: text(task, "method"),
        source: text(task, "source"),
        tags: task["tags"]
            .as_array()
            .map(|tags| tags.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect())
            .unwrap_or_default(),
        evidence_sha256: None,
        scan_id,
    })
}

/// Reads `{results: [...], total, has_more}`.
pub fn parse_page(raw: &[u8]) -> Result<Page, String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    let results = answer.get("results").and_then(Value::as_array).ok_or("no list of `results`")?;
    let scans: Vec<WebsiteScan> = results.iter().filter_map(scan).collect();
    let next = results.last().and_then(|last| last["sort"].as_array()).map(|sort| {
        let part = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        sort.iter().map(part).collect::<Vec<_>>().join(",")
    });
    Ok(Page {
        listed: results.len(),
        skipped: results.len() - scans.len(),
        scans,
        total: whole(&answer, "total"),
        next: next.filter(|s| !s.is_empty()),
        limit_days: whole(&answer, "search_date_limit_days"),
    })
}

/// A refused request's own words.
pub fn parse_refusal(raw: &[u8]) -> String {
    let answer: Value = serde_json::from_slice(raw).unwrap_or_default();
    let mut words: Vec<String> =
        ["message", "description"].iter().filter_map(|key| text(&answer, key)).collect();
    words.dedup();
    if words.is_empty() {
        return "no reason given".to_owned();
    }
    words.join(": ").chars().take(300).collect()
}
