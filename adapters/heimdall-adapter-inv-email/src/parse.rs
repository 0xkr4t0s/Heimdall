//! What `heimdall-holehe` and Gravatar said (pure).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A site's answer about an address (`tools/py/holehe/heimdall_holehe.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Registered,
    /// It says it knows an address nobody has.
    Unreliable,
    NotRegistered,
    Unanswered,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Site {
    /// holehe's name for the site.
    pub site: String,
    pub domain: Option<String>,
    /// How the site was asked: `register`, `login`, `password recovery` or `other`.
    pub method: Option<String>,
    pub status: Status,
    /// What the site says about an address nobody has; only for one that knows the address.
    #[serde(default)]
    pub control: Option<Status>,
    /// Masked, as the site shows it.
    pub recovery_email: Option<String>,
    pub recovery_phone: Option<String>,
    pub name: Option<String>,
    pub created_at: Option<String>,
}

/// One line of `heimdall-holehe`'s output.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Line {
    Info {
        sites: usize,
    },
    Site(Site),
    /// `answered` counts answers over HTTPS: with none, the route is down.
    End {
        requests: u64,
        answered: u64,
    },
}

pub fn parse_line(line: &str) -> Result<Line, String> {
    serde_json::from_str(line)
        .map_err(|e| format!("heimdall-holehe printed something else than its lines: {e}"))
}

/// A page or account the owner of a Gravatar profile linked to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub service: Option<String>,
    pub url: String,
}

/// The public part of a Gravatar profile (REST API v3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// The last part of the profile's address.
    pub username: Option<String>,
    pub profile_url: Option<String>,
    pub avatar_url: Option<String>,
    pub name: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub job_title: Option<String>,
    pub company: Option<String>,
    /// The accounts Gravatar verified and shows.
    pub links: Vec<Link>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn web(value: &Value, key: &str) -> Option<String> {
    text(value, key).filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}

/// A 200 answer of `/profiles/{hash}`. Fields of an odd type are left out.
pub fn parse_profile(raw: &[u8]) -> Result<Profile, String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    if text(&answer, "hash").is_none() {
        return Err("not a profile".to_owned());
    }
    let profile_url = web(&answer, "profile_url");
    let username = profile_url
        .as_deref()
        .and_then(|url| url.split_once("://")?.1.trim_end_matches('/').split_once('/'))
        .and_then(|(_, path)| path.rsplit('/').next())
        .filter(|slug| !slug.is_empty() && !slug.contains(['?', '#', '%']))
        .map(str::to_owned);
    let links = answer
        .get("verified_accounts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|account| account.get("is_hidden") != Some(&Value::Bool(true)))
        .filter_map(|account| {
            Some(Link { service: text(account, "service_label"), url: web(account, "url")? })
        })
        .collect();
    Ok(Profile {
        username,
        profile_url,
        avatar_url: web(&answer, "avatar_url"),
        name: text(&answer, "display_name"),
        bio: text(&answer, "description"),
        location: text(&answer, "location"),
        job_title: text(&answer, "job_title"),
        company: text(&answer, "company"),
        links,
    })
}
