//! Pure parsing (04 §3 rule 2): an answer of `claims:search` or `claims:imageSearch` → one
//! [`FactCheckHit`] per published review.

use heimdall_adapter_sdk::revimg_kit::http_url;
use heimdall_ftm::normalize::canonical_url;
use heimdall_ftm::pyurl::urlsplit;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The source the hits come from, as `HdWebResult.engines` names it.
pub const ENGINE: &str = "google_fact_check";

/// One published fact check of one claim: a web result with its publisher and rating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactCheckHit {
    pub engine: String,
    /// What was searched: the claim, a passage of the evidence text, or the image's address.
    pub query: String,
    /// The evidence item the passage comes from.
    pub source_sha256: Option<String>,
    /// From 1, in the order the API gave.
    pub rank: usize,
    /// The fact-checking article.
    pub url: String,
    /// 03 §3, so the same page found by other tools groups with it.
    pub canonical_url: String,
    pub title: Option<String>,
    /// The article's host.
    pub site_name: Option<String>,
    pub publisher: Option<String>,
    /// The publisher's site as the API names it, e.g. `fullfact.org`.
    pub publisher_site: Option<String>,
    /// The publisher's own words, e.g. "Mostly false", in the article's language.
    pub rating: Option<String>,
    /// The claim that was checked, which may not be the one searched for.
    pub claim: Option<String>,
    pub claimant: Option<String>,
    pub claim_date: Option<String>,
    pub review_date: Option<String>,
    pub language: Option<String>,
    /// The captured answer this hit was parsed from.
    pub evidence_sha256: Option<String>,
}

/// A page of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    /// Ranked from 1 within the page; `query` and the evidence hashes are the caller's to set.
    pub hits: Vec<FactCheckHit>,
    /// Reviews left out because they name no web page.
    pub skipped: usize,
    pub next: Option<String>,
}

fn text(object: &Value, key: &str) -> Option<String> {
    let value = object.get(key)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// The list under `key`. The API leaves empty fields out, so a missing one is an empty list.
fn list<'a>(object: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("`{key}` is not a list")),
    }
}

/// Reads an answer of either method: `{claims: [Claim]}`, or `{results: [{claim: Claim}]}` for an
/// image.
pub fn parse_page(raw: &[u8]) -> Result<Page, String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    if !answer.is_object() {
        return Err("not a JSON object".to_owned());
    }
    let mut claims: Vec<&Value> = list(&answer, "claims")?.iter().collect();
    claims.extend(list(&answer, "results")?.iter().filter_map(|result| result.get("claim")));

    let mut page = Page { next: text(&answer, "nextPageToken"), ..Page::default() };
    for claim in claims {
        for review in list(claim, "claimReview")? {
            let Some(url) = text(review, "url").and_then(|url| http_url(&url).ok()) else {
                page.skipped += 1;
                continue;
            };
            let publisher = review.get("publisher").unwrap_or(&Value::Null);
            page.hits.push(FactCheckHit {
                engine: ENGINE.to_owned(),
                query: String::new(),
                source_sha256: None,
                rank: page.hits.len() + 1,
                canonical_url: canonical_url(&url),
                title: text(review, "title"),
                site_name: urlsplit(&url).ok().and_then(|parts| parts.hostname()),
                publisher: text(publisher, "name"),
                publisher_site: text(publisher, "site"),
                rating: text(review, "textualRating"),
                claim: text(claim, "text"),
                claimant: text(claim, "claimant"),
                claim_date: text(claim, "claimDate"),
                review_date: text(review, "reviewDate"),
                language: text(review, "languageCode"),
                evidence_sha256: None,
                url,
            });
        }
    }
    Ok(page)
}

/// A refused request's message, and whether the refusal is about the API key.
pub fn parse_refusal(raw: &[u8]) -> (String, bool) {
    let answer: Value = serde_json::from_slice(raw).unwrap_or_default();
    let error = &answer["error"];
    let about_key = error["details"].as_array().is_some_and(|details| {
        details.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.starts_with("API_KEY_")))
    });
    let message = text(error, "message").unwrap_or_else(|| "no reason given".to_owned());
    (message.chars().take(200).collect(), about_key)
}
