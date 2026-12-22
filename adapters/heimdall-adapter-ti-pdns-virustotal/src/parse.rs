//! Pure parsing (04 §3 rule 2): a page of VirusTotal `resolution` objects.

use heimdall_core::timeutil::py_isoformat;
use heimdall_ftm::normalize;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::input::Target;

/// One domain seen pointing at one address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassiveDnsHit {
    /// What was looked up.
    pub target: String,
    /// From 1, in the order VirusTotal gave.
    pub rank: usize,
    pub domain: String,
    pub ip_address: String,
    /// The date VirusTotal gives the resolution. It gives one, so neither when the domain began to
    /// point there nor when it stopped is known.
    pub seen_at: Option<String>,
    /// Who saw it, as VirusTotal names it.
    pub resolver: Option<String>,
    /// The captured answer this hit was parsed from.
    pub evidence_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    /// Ranked from 1 within the page; the evidence hash is the caller's to set.
    pub hits: Vec<PassiveDnsHit>,
    /// Entries that can't be read or are about something else than the target.
    pub skipped: usize,
    /// How many resolutions VirusTotal has in all, when it says.
    pub total: Option<u64>,
    pub cursor: Option<String>,
}

fn text<'a>(object: &'a Value, key: &str) -> Option<&'a str> {
    object.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn hit(entry: &Value, target: &Target) -> Option<PassiveDnsHit> {
    let attributes = entry.get("attributes")?;
    let domain = normalize::domain(text(attributes, "host_name")?).ok()?;
    let ip_address = normalize::ip(text(attributes, "ip_address")?).ok()?;
    let about_target = match target {
        Target::Domain(name) => {
            domain.strip_suffix(name.as_str()).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
        }
        Target::Ip(ip) => ip_address == *ip,
    };
    if !about_target {
        return None;
    }
    let seen_at = attributes
        .get("date")
        .and_then(Value::as_i64)
        .filter(|seconds| *seconds > 0)
        .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map(py_isoformat);
    Some(PassiveDnsHit {
        target: target.as_str().to_owned(),
        rank: 0,
        domain,
        ip_address,
        seen_at,
        resolver: text(attributes, "resolver").map(str::to_owned),
        evidence_sha256: None,
    })
}

pub fn parse_page(raw: &[u8], target: &Target) -> Result<Page, String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    let entries = answer.get("data").and_then(Value::as_array).ok_or("no `data` list")?;
    let meta = answer.get("meta").unwrap_or(&Value::Null);
    let mut page = Page {
        total: meta.get("count").and_then(Value::as_u64),
        cursor: text(meta, "cursor").map(str::to_owned),
        ..Page::default()
    };
    for entry in entries {
        match hit(entry, target) {
            Some(mut hit) => {
                hit.rank = page.hits.len() + 1;
                page.hits.push(hit);
            }
            None => page.skipped += 1,
        }
    }
    Ok(page)
}

/// A refused request's reason: `{"error": {"code", "message"}}`.
pub fn parse_refusal(raw: &[u8]) -> String {
    let answer: Value = serde_json::from_slice(raw).unwrap_or_default();
    let error = &answer["error"];
    let message = text(error, "message").or_else(|| text(error, "code")).unwrap_or("no reason given");
    message.chars().take(200).collect()
}
