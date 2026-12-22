//! What a run searches for: exactly one of a domain and an address.

use heimdall_adapter_sdk::pystr::{repr, strip};
use heimdall_adapter_sdk::revimg_kit::http_url;
use heimdall_adapter_sdk::{AdapterInput, InputError, check_public_url};
use heimdall_ftm::normalize::{self, registrable_domain};
use heimdall_ftm::pyurl::urlsplit;
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};

pub const MAX_RESULTS: i64 = 1000;
const DEFAULT_RESULTS: i64 = 100;
const MAX_AGE_DAYS: i64 = 36_500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// Normalised; never a public suffix. Names under it are searched too.
    Domain(String),
    /// One public web address.
    Url(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlscanInput {
    pub subject: Subject,
    /// Only scans this recent.
    pub max_age_days: Option<i64>,
    /// Scans kept, newest first.
    pub max_results: i64,
}

/// A value inside a quoted string of the query language.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

impl UrlscanInput {
    /// The search in urlscan's query language (Elasticsearch's query string). A scan matches by the
    /// address that was submitted or by the page it ended on.
    pub fn query(&self) -> String {
        let mut terms = Vec::new();
        match &self.subject {
            Subject::Domain(domain) => {
                // A domain holds no reserved character but the hyphen.
                let domain = domain.replace('-', "\\-");
                terms.extend(["page", "task"].map(|side| format!("{side}.domain:{domain}")));
            }
            Subject::Url(url) => {
                // Exact match, so an address is asked for with and without its last slash.
                let mut spellings = vec![url.clone()];
                if let Some(bare) = url.strip_suffix('/') {
                    spellings.push(bare.to_owned());
                } else if !url.contains(['?', '#']) {
                    spellings.push(format!("{url}/"));
                }
                for spelling in spellings {
                    let value = quoted(&spelling);
                    terms.extend(["page", "task"].map(|side| format!("{side}.url.keyword:{value}")));
                }
            }
        }
        let any = format!("({})", terms.join(" OR "));
        match self.max_age_days {
            Some(days) => format!("{any} AND date:>now-{days}d"),
            None => any,
        }
    }

    /// The host that names in the graph must equal or be under; none for a bare IP address.
    pub fn scope(&self) -> Option<String> {
        match &self.subject {
            Subject::Domain(domain) => Some(domain.clone()),
            Subject::Url(url) => host_of(url),
        }
    }

    pub fn label(&self) -> &str {
        match &self.subject {
            Subject::Domain(value) | Subject::Url(value) => value,
        }
    }
}

/// The domain name an address is on; none when it is on an IP address.
pub fn host_of(url: &str) -> Option<String> {
    let host = urlsplit(url).ok()?.hostname()?;
    if normalize::ip(&host).is_ok() { None } else { normalize::domain(&host).ok() }
}

fn read_domain(text: &str) -> Result<String, String> {
    let not_a_domain = || format!("not a domain: {}", repr(text));
    if normalize::ip(text).is_ok() {
        return Err(not_a_domain());
    }
    let name = normalize::domain(text).map_err(|_| not_a_domain())?;
    match registrable_domain(&name) {
        Ok(Some(_)) if name.contains('.') => Ok(name),
        // "com", "github.io": far too broad to ask about.
        Ok(None) if name.contains('.') => Err(format!("{name} is a public suffix, not a domain")),
        _ => Err(not_a_domain()),
    }
}

fn read_url(text: &str) -> Result<String, String> {
    let url = http_url(text).map_err(|(_, message)| message)?;
    check_public_url(&url).map_err(|e| e.message)?;
    // The address goes to urlscan as it is.
    if urlsplit(&url).is_ok_and(|parts| parts.username().is_some() || parts.password().is_some()) {
        return Err("the URL holds a user name or password; leave it out".to_owned());
    }
    Ok(url)
}

/// A text field; an empty one counts as not given.
fn text<T>(
    object: &Map<String, Value>,
    field: &str,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&str) -> Result<T, String>,
) -> Option<T> {
    let result = match object.get(field) {
        None | Some(Value::Null) => return None,
        Some(Value::String(s)) if strip(s).is_empty() => return None,
        Some(Value::String(s)) => read(strip(s)),
        Some(_) => Err("Input should be a valid string".to_owned()),
    };
    result.map_err(|message| errors.push(InputError::at(field, message))).ok()
}

fn int(object: &Map<String, Value>, field: &str, max: i64, errors: &mut Vec<InputError>) -> Option<i64> {
    let raw = object.get(field).filter(|v| !v.is_null())?;
    let result = lax::int(raw).and_then(|n| {
        if (1..=max).contains(&n) { Ok(n) } else { Err(format!("Input should be between 1 and {max}")) }
    });
    result.map_err(|message| errors.push(InputError::at(field, message))).ok()
}

impl AdapterInput for UrlscanInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of UrlscanInput",
            )]);
        };
        let mut errors = Vec::new();
        let domain = text(object, "domain", &mut errors, read_domain);
        let url = text(object, "url", &mut errors, read_url);
        let max_age_days = int(object, "max_age_days", MAX_AGE_DAYS, &mut errors);
        let max_results = int(object, "max_results", MAX_RESULTS, &mut errors).unwrap_or(DEFAULT_RESULTS);
        if !errors.is_empty() {
            return Err(errors);
        }
        let subject = match (domain, url) {
            (Some(domain), None) => Subject::Domain(domain),
            (None, Some(url)) => Subject::Url(url),
            _ => return Err(vec![InputError::new(Vec::new(), "give exactly one of domain and url")]),
        };
        Ok(Self { subject, max_age_days, max_results })
    }

    fn dump(&self) -> Option<Value> {
        let (domain, url) = match &self.subject {
            Subject::Domain(domain) => (Some(domain), None),
            Subject::Url(url) => (None, Some(url)),
        };
        Some(json!({
            "domain": domain,
            "url": url,
            "max_age_days": self.max_age_days,
            "max_results": self.max_results,
        }))
    }

    fn json_schema() -> Value {
        let optional = |title: &str, description: &str, inner: Value| {
            json!({
                "anyOf": [inner, {"type": "null"}], "default": null,
                "title": title, "description": description,
            })
        };
        json!({
            "title": "UrlscanInput",
            "type": "object",
            "description": "Give exactly one of a domain and an address. Only past scans are searched; nothing is scanned.",
            "properties": {
                "domain": optional("Domain", "The site and every name under it", json!({"type": "string"})),
                "url": optional("URL", "Scans of exactly this address, or that ended on it",
                    json!({"type": "string"})),
                "max_age_days": optional("Maximum age in days", "Only scans this recent",
                    json!({"type": "integer", "minimum": 1, "maximum": MAX_AGE_DAYS})),
                "max_results": {
                    "type": "integer", "default": DEFAULT_RESULTS, "minimum": 1, "maximum": MAX_RESULTS,
                    "title": "Max results", "description": "Scans kept, newest first",
                },
            },
        })
    }
}
