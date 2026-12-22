//! What a run searches for: exactly one of a claim, an image's address and an evidence item.

use std::sync::LazyLock;

use heimdall_adapter_sdk::pystr::{collapse_space, len, strip};
use heimdall_adapter_sdk::{AdapterInput, InputError, check_public_url};
use heimdall_core::evidence::Sha256Hex;
use heimdall_ftm::normalize;
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

pub const MAX_QUERY_CHARS: usize = 500;
pub const MAX_RESULTS: i64 = 50;
const MAX_AGE_DAYS: i64 = 36_500;
const LANGUAGE_PATTERN: &str = "^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$";

/// The subject of the search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// A claim in words.
    Claim(String),
    /// A public image, which Google fetches itself.
    Image(String),
    /// The text of an evidence item of the case.
    Evidence(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactCheckInput {
    pub subject: Subject,
    pub language: Option<String>,
    /// Only reviews by this publisher (not for images).
    pub publisher_site: Option<String>,
    /// Only claims or reviews this recent (not for images).
    pub max_age_days: Option<i64>,
    /// Fact checks kept per search.
    pub max_results: i64,
}

#[derive(Serialize)]
struct Dump<'a> {
    query: Option<&'a str>,
    image_url: Option<&'a str>,
    evidence_sha256: Option<&'a str>,
    language: Option<&'a str>,
    publisher_site: Option<&'a str>,
    max_age_days: Option<i64>,
    max_results: i64,
}

/// A text field, its spaces collapsed; an empty one counts as not given.
fn text(object: &Map<String, Value>, field: &str, errors: &mut Vec<InputError>) -> Option<String> {
    match object.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(strip(&collapse_space(s)).to_owned()).filter(|s| !s.is_empty()),
        Some(_) => {
            errors.push(InputError::at(field, "Input should be a valid string"));
            None
        }
    }
}

fn int(object: &Map<String, Value>, field: &str, max: i64, errors: &mut Vec<InputError>) -> Option<i64> {
    let raw = object.get(field).filter(|v| !v.is_null())?;
    match lax::int(raw) {
        Ok(n) if (1..=max).contains(&n) => Some(n),
        Ok(_) => {
            errors.push(InputError::at(field, format!("Input should be between 1 and {max}")));
            None
        }
        Err(message) => {
            errors.push(InputError::at(field, message));
            None
        }
    }
}

impl AdapterInput for FactCheckInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| {
            #[allow(clippy::unwrap_used)] // a constant pattern
            Regex::new(LANGUAGE_PATTERN).unwrap()
        });
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of FactCheckInput",
            )]);
        };
        let mut errors = Vec::new();
        let query = text(object, "query", &mut errors);
        let image = text(object, "image_url", &mut errors);
        let evidence = text(object, "evidence_sha256", &mut errors);
        let language = text(object, "language", &mut errors);
        let publisher = text(object, "publisher_site", &mut errors);
        let max_age_days = int(object, "max_age_days", MAX_AGE_DAYS, &mut errors);
        let max_results = int(object, "max_results", MAX_RESULTS, &mut errors).unwrap_or(10);

        if query.as_deref().is_some_and(|q| len(q) > MAX_QUERY_CHARS) {
            errors.push(InputError::at(
                "query",
                format!("String should have at most {MAX_QUERY_CHARS} characters"),
            ));
        }
        if let Some(url) = &image {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                errors.push(InputError::at("image_url", "URL scheme should be 'http' or 'https'"));
            } else if let Err(e) = check_public_url(url) {
                errors.push(InputError::at("image_url", e.message));
            }
        }
        let evidence = evidence.map(|sha| sha.to_lowercase());
        if evidence.as_deref().is_some_and(|sha| sha.parse::<Sha256Hex>().is_err()) {
            errors.push(InputError::at("evidence_sha256", "Input should be a SHA-256 in hexadecimal"));
        }
        if language.as_deref().is_some_and(|l| !LANGUAGE.is_match(l)) {
            errors.push(InputError::at(
                "language",
                format!("String should match pattern '{LANGUAGE_PATTERN}'"),
            ));
        }
        let publisher_site = publisher.and_then(|site| {
            normalize::domain(&site)
                .map_err(|_| errors.push(InputError::at("publisher_site", "Input should be a domain name")))
                .ok()
        });
        if image.is_some() && (object_has(object, "publisher_site") || object_has(object, "max_age_days")) {
            errors.push(InputError::new(
                Vec::new(),
                "an image search can't be limited by publisher_site or max_age_days",
            ));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let subject = match (query, image, evidence) {
            (Some(q), None, None) => Subject::Claim(q),
            (None, Some(url), None) => Subject::Image(url),
            (None, None, Some(sha)) => Subject::Evidence(sha),
            _ => {
                return Err(vec![InputError::new(
                    Vec::new(),
                    "give exactly one of query, image_url and evidence_sha256",
                )]);
            }
        };
        Ok(Self { subject, language, publisher_site, max_age_days, max_results })
    }

    fn dump(&self) -> Option<Value> {
        let (mut query, mut image_url, mut evidence_sha256) = (None, None, None);
        match &self.subject {
            Subject::Claim(q) => query = Some(q.as_str()),
            Subject::Image(url) => image_url = Some(url.as_str()),
            Subject::Evidence(sha) => evidence_sha256 = Some(sha.as_str()),
        }
        serde_json::to_value(Dump {
            query,
            image_url,
            evidence_sha256,
            language: self.language.as_deref(),
            publisher_site: self.publisher_site.as_deref(),
            max_age_days: self.max_age_days,
            max_results: self.max_results,
        })
        .ok()
    }

    fn json_schema() -> Value {
        let optional = |title: &str, description: &str, inner: Value| {
            json!({
                "anyOf": [inner, {"type": "null"}], "default": null,
                "title": title, "description": description,
            })
        };
        json!({
            "title": "FactCheckInput",
            "type": "object",
            "description": "Give exactly one of a claim, an image address and an evidence item.",
            "properties": {
                "query": optional("Claim", "The claim in a few words",
                    json!({"type": "string", "maxLength": MAX_QUERY_CHARS})),
                "image_url": optional("Image URL",
                    "A public image on the web; Google fetches it, so never one that isn't public already",
                    json!({"type": "string"})),
                "evidence_sha256": optional("Text evidence",
                    "SHA-256 of a text, page or transcript of this case; its first passages are searched",
                    json!({"type": "string", "pattern": "^[0-9a-f]{64}$"})),
                "language": optional("Language", "Only reviews in this language, e.g. \"en\" or \"de\"",
                    json!({"type": "string", "pattern": LANGUAGE_PATTERN})),
                "publisher_site": optional("Publisher site", "Only reviews by this site, e.g. \"fullfact.org\"",
                    json!({"type": "string"})),
                "max_age_days": optional("Maximum age in days", "Of the claim or its review, whichever is newer",
                    json!({"type": "integer", "minimum": 1, "maximum": MAX_AGE_DAYS})),
                "max_results": {
                    "type": "integer", "default": 10, "minimum": 1, "maximum": MAX_RESULTS,
                    "title": "Max results", "description": "Fact checks kept per search",
                },
            },
        })
    }
}

fn object_has(object: &Map<String, Value>, field: &str) -> bool {
    object.get(field).is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
}
