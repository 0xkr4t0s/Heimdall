//! Pure parsing (04 §3 rule 2): the API's list of breaches → one [`BreachHit`] each.

use std::sync::LazyLock;

use heimdall_adapter_sdk::html::Document;
use heimdall_adapter_sdk::pystr::{collapse_space, prefix, strip};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One breach the address is in, as Have I Been Pwned describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreachHit {
    pub email: String,
    /// The breach's stable name, e.g. "Adobe".
    pub name: String,
    /// The name to show, which can change.
    pub title: Option<String>,
    /// The site the data came from; some breaches (lists put together from many) have none.
    pub domain: Option<String>,
    pub breach_date: Option<String>,
    /// When Have I Been Pwned added it.
    pub added_date: Option<String>,
    /// Accounts in the whole breach.
    pub accounts: Option<u64>,
    /// What kinds of data leaked, e.g. "Passwords". Which of them leaked for this address isn't known.
    pub data_classes: Vec<String>,
    /// Plain text.
    pub description: Option<String>,
    /// False when the data could not be confirmed as real.
    pub verified: bool,
    /// Likely made up, though it may hold real addresses.
    pub fabricated: bool,
    /// A list used for sending spam, not a breach of a service.
    pub spam_list: bool,
    /// Taken from people's own machines by malware.
    pub malware: bool,
    pub stealer_log: bool,
    /// The captured answer this was parsed from.
    pub evidence_sha256: Option<String>,
}

impl BreachHit {
    /// How far the breach, and so the address's place in it, can be relied on (03 §6).
    pub fn confidence(&self) -> f64 {
        match (self.fabricated, self.verified) {
            (true, _) => 0.3,
            (false, false) => 0.6,
            (false, true) => 1.0,
        }
    }
}

fn text(object: &Value, key: &str) -> Option<String> {
    let value = strip(object.get(key)?.as_str()?);
    (!value.is_empty()).then(|| value.to_owned())
}

/// The description's words: it comes with links and emphasis.
fn plain(html: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(r"(?s)</?[a-zA-Z!][^>]*>").unwrap()
    });
    // What is left has no elements; parsing it decodes the character references.
    let doc = Document::parse(&TAG.replace_all(html, "").replace('<', "&lt;"));
    strip(&collapse_space(&doc.text(doc.root(), ""))).to_owned()
}

/// The breaches of an answer, newest first, and how many entries had no name.
pub fn parse_breaches(raw: &[u8], email: &str) -> Result<(Vec<BreachHit>, usize), String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    let entries = answer.as_array().ok_or("not a list of breaches")?;
    let mut hits: Vec<BreachHit> = entries
        .iter()
        .filter_map(|entry| {
            let flag = |key: &str| entry.get(key).and_then(Value::as_bool);
            Some(BreachHit {
                email: email.to_owned(),
                name: text(entry, "Name")?,
                title: text(entry, "Title"),
                domain: text(entry, "Domain"),
                breach_date: text(entry, "BreachDate"),
                added_date: text(entry, "AddedDate"),
                accounts: entry.get("PwnCount").and_then(Value::as_u64),
                data_classes: entry
                    .get("DataClasses")
                    .and_then(Value::as_array)
                    .map(|classes| classes.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default(),
                description: text(entry, "Description").map(|d| plain(&d)).filter(|d| !d.is_empty()),
                // Only an answer that says so counts as verified.
                verified: flag("IsVerified").unwrap_or(false),
                fabricated: flag("IsFabricated").unwrap_or(false),
                spam_list: flag("IsSpamList").unwrap_or(false),
                malware: flag("IsMalware").unwrap_or(false),
                stealer_log: flag("IsStealerLog").unwrap_or(false),
                evidence_sha256: None,
            })
        })
        .collect();
    hits.sort_by(|a, b| b.breach_date.cmp(&a.breach_date)); // ISO dates; those without one last
    let unnamed = entries.len() - hits.len();
    Ok((hits, unnamed))
}

/// Why a request was refused: `{"statusCode": …, "message": …}`.
pub fn parse_refusal(raw: &[u8]) -> String {
    let answer: Value = serde_json::from_slice(raw).unwrap_or_default();
    let message = text(&answer, "message").unwrap_or_else(|| "no reason given".to_owned());
    prefix(&message, 200).to_owned()
}
