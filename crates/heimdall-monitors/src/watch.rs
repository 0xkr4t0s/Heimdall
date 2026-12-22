//! Which adapters can be watched. A monitor needs to know when a result of today is the same thing as
//! a result of yesterday, and that is a fact about the adapter's results, so each adapter that can be
//! watched has a row in [`WATCHES`]. An adapter without one can't be: comparing whole results would
//! report every new rank, time and evidence hash as news.
//!
//! **To make an adapter watchable**, add its row here and its result type to `tests/watch.rs`, which
//! holds the field names to what the adapter really writes.

use heimdall_core::canonical::{canonical_json, sha256_hex};
use heimdall_core::timeutil::parse_py_isoformat;
use serde_json::{Map, Value, json};
use time::{Duration, OffsetDateTime, UtcOffset};

/// The most characters of a title that are kept.
const MAX_TITLE: usize = 300;
/// The most names of a certificate that its title has.
const MAX_NAMES: usize = 3;

/// What a watch reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reports {
    /// A key no earlier check had.
    pub new: bool,
    /// A field of [`Watch::watched`] with another value than before.
    pub changed: bool,
    /// A key the last check had and this one hasn't. Only for sources whose answer is complete: a
    /// search engine that leaves a page out says nothing about the page.
    pub gone: bool,
}

/// How the results of one adapter are compared.
#[derive(Debug, Clone, Copy)]
pub struct Watch {
    pub adapter: &'static str,
    /// The kind of `jobs.run_result` that is compared; other kinds are ignored.
    pub result: &'static str,
    /// What one result is called: singular and plural.
    pub noun: (&'static str, &'static str),
    /// The fields that identify a result from check to check.
    pub key: &'static [&'static str],
    /// The fields whose change is news.
    pub watched: &'static [&'static str],
    pub title: fn(&Value) -> String,
    pub url: Option<&'static str>,
    pub reports: Reports,
    /// The field that says when a result came to be, for a source that doesn't always give all it
    /// has: a result no check had before is news only if it is recent ([`LATE`]).
    pub dated: Option<&'static str>,
    /// Switches laid over the operator's input in every check, for an adapter that answers a monitor
    /// otherwise than an operator.
    pub switches: &'static [&'static str],
    /// Fields of the adapter's input that a check doesn't use; the form leaves them out.
    pub unused: &'static [&'static str],
    /// The field that lists a result's photos and videos, for the `new_video` recipe ([`crate::media`]).
    pub media: Option<&'static str>,
}

/// How long after its date a result can reach a source and still be news.
pub const LATE: Duration = Duration::days(14);

/// What most rows have.
const PLAIN: Watch = Watch {
    adapter: "",
    result: "",
    noun: ("", ""),
    key: &[],
    watched: &[],
    title: |_| String::new(),
    url: None,
    reports: NEW_ONLY,
    dated: None,
    switches: &[],
    unused: &[],
    media: None,
};

const NEW_ONLY: Reports = Reports { new: true, changed: false, gone: false };

/// Every adapter that can be watched, by name.
pub const WATCHES: &[Watch] = &[
    Watch {
        adapter: "capture_channel",
        result: "ChannelPost",
        noun: ("post", "posts"),
        key: &["key"],
        watched: &[],
        title: |r| first(r, &["title", "url"]),
        url: Some("url"),
        // A page of a channel never says that a post is gone.
        reports: NEW_ONLY,
        media: Some("media"),
        ..PLAIN
    },
    Watch {
        adapter: "fact_google",
        result: "FactCheckHit",
        noun: ("fact check", "fact checks"),
        // One article can check several claims, each with its own rating.
        key: &["canonical_url", "claim"],
        watched: &["rating"],
        title: |r| first(r, &["title", "claim", "url"]),
        url: Some("url"),
        reports: Reports { new: true, changed: true, gone: false },
        ..PLAIN
    },
    Watch {
        adapter: "geo_cdse",
        result: "SentinelScene",
        noun: ("satellite picture", "satellite pictures"),
        // One pass: it comes as several overlapping tiles, and can be processed again later.
        key: &["platform", "acquired_at"],
        title: satellite_pass,
        url: Some("url"),
        reports: NEW_ONLY,
        dated: Some("acquired_at"),
        switches: &["watch"],
        unused: &["mode", "date_from", "date_to", "max_results", "scene_id", "style", "resolution_m"],
        ..PLAIN
    },
    Watch {
        adapter: "inv_username",
        result: "AccountHit",
        noun: ("account", "accounts"),
        key: &["platform", "username"],
        watched: &[],
        title: |r| format!("{} on {}", first(r, &["username"]), first(r, &["platform"])),
        url: Some("profile_url"),
        reports: NEW_ONLY,
        ..PLAIN
    },
    Watch {
        adapter: "ti_crtsh",
        result: "CtListing",
        noun: ("certificate", "certificates"),
        // Not the crt.sh ID: a precertificate and its certificate have one each.
        key: &["issuer", "serial", "not_before"],
        title: certificate,
        url: Some("url"),
        reports: NEW_ONLY,
        // crt.sh leaves some out when there are many, and a check lists the newest only. It doesn't
        // say when a certificate was logged; most are within minutes of their start.
        dated: Some("not_before"),
        switches: &["watch"],
        unused: &["include_expired", "max_certificates", "max_subdomains"],
        ..PLAIN
    },
    Watch {
        adapter: "ti_dns",
        result: "DnsRecordSet",
        noun: ("record type", "record types"),
        key: &["domain", "rrtype"],
        watched: &["values"],
        title: |r| format!("{} records of {}", first(r, &["rrtype"]), first(r, &["domain"])),
        // A type that has no answer has no result: its return is no news.
        reports: Reports { new: false, changed: true, gone: false },
        switches: &["watch"],
        ..PLAIN
    },
    Watch {
        adapter: "ti_rdap",
        result: "RdapDomain",
        noun: ("registration record", "registration records"),
        // The registry's record and the registrar's are two results of one run.
        key: &["ldh_name", "source_url"],
        watched: &["registrar", "registrant", "registered_at", "expires_at", "nameservers", "status"],
        title: |r| first(r, &["ldh_name"]),
        url: None,
        // The registrar's record is missing whenever its server doesn't answer: its return is no news.
        reports: Reports { new: false, changed: true, gone: false },
        ..PLAIN
    },
    Watch {
        adapter: "web_search",
        result: "WebSearchHit",
        noun: ("page", "pages"),
        key: &["canonical_url"],
        watched: &[],
        title: |r| first(r, &["title", "url"]),
        url: Some("url"),
        reports: NEW_ONLY,
        ..PLAIN
    },
];

/// The adapter's row, if it can be watched.
pub fn watch_of(adapter: &str) -> Option<&'static Watch> {
    WATCHES.iter().find(|w| w.adapter == adapter)
}

/// The first of the fields that holds text.
fn first(result: &Value, fields: &[&str]) -> String {
    fields
        .iter()
        .filter_map(|f| result.get(f).and_then(Value::as_str))
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// "Sentinel-2B on 2026-11-14 at 22:18 UTC".
fn satellite_pass(result: &Value) -> String {
    let platform = first(result, &["platform"]);
    let name = platform.strip_prefix("sentinel-").map(|which| format!("Sentinel-{}", which.to_uppercase()));
    let name = name.unwrap_or_else(|| "Sentinel".to_owned());
    match utc_time(&first(result, &["acquired_at"])).map(|at| at.to_offset(UtcOffset::UTC)) {
        Some(at) => format!("{name} on {} at {:02}:{:02} UTC", at.date(), at.hour(), at.minute()),
        None => name,
    }
}

/// "www.example.com, example.com and 3 more, from Let's Encrypt".
fn certificate(result: &Value) -> String {
    let names: Vec<&str> = result
        .get("names")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut out = match names.len() {
        0 => "a certificate without names".to_owned(),
        n if n <= MAX_NAMES => names.join(", "),
        n => format!("{} and {} more", names[..MAX_NAMES].join(", "), n - MAX_NAMES),
    };
    // The organisation of "C=US, O=Let's Encrypt, CN=R11"; a comma inside quotes is part of it.
    let issuer = first(result, &["issuer"]);
    if let Some(from) = issuer.split_once("O=").map(|(_, rest)| match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or(quoted),
        None => rest.split(',').next().unwrap_or(rest),
    }) {
        out.push_str(&format!(", from {from}"));
    }
    out
}

/// One result, as a monitor compares it.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// SHA-256 of the canonical JSON of the key fields, so a long URL is no problem for the index.
    pub key: String,
    pub title: String,
    pub url: Option<String>,
    pub watched: Map<String, Value>,
    /// The key fields and the watched ones as they are in the result: what a rule can take (CORE-016).
    pub values: Map<String, Value>,
    /// The evidence item the result names, if it names one.
    pub evidence_sha256: Option<String>,
    /// When it came to be ([`Watch::dated`]).
    pub dated: Option<OffsetDateTime>,
    /// What the `new_video` recipe can start from: a saved photo or video, or a page with a video.
    pub media: Vec<Value>,
    /// The saved photos among them, by hash and each once: what a rule can hand the geolocation agent.
    pub photos: Vec<String>,
}

impl Watch {
    /// Reads a result; `None` when it has none of the key fields, so it can't be told apart.
    pub fn read(&self, result: &Value) -> Option<Found> {
        let field = |name: &str| result.get(name).cloned().unwrap_or(Value::Null);
        let key: Vec<Value> = self.key.iter().map(|f| field(f)).collect();
        if key.iter().all(Value::is_null) {
            return None;
        }
        let watched: Map<String, Value> =
            self.watched.iter().map(|f| ((*f).to_owned(), settled(field(f)))).collect();
        let mut values: Map<String, Value> = self.key.iter().map(|f| ((*f).to_owned(), field(f))).collect();
        values.extend(watched.clone());
        let media: &[Value] =
            self.media.and_then(|f| result.get(f)).and_then(Value::as_array).map_or(&[], Vec::as_slice);
        Some(Found {
            key: sha256_hex(canonical_json(&Value::Array(key)).as_bytes()),
            title: (self.title)(result).chars().take(MAX_TITLE).collect(),
            url: self
                .url
                .and_then(|f| result.get(f))
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())
                .map(str::to_owned),
            watched,
            values,
            evidence_sha256: result.get("evidence_sha256").and_then(Value::as_str).map(str::to_owned),
            dated: self.dated.and_then(|f| result.get(f)).and_then(Value::as_str).and_then(utc_time),
            media: media.iter().filter_map(start_of).collect(),
            photos: photos_of(media),
        })
    }

    /// What one result, or several, are called.
    pub fn noun(&self, n: usize) -> &'static str {
        if n == 1 { self.noun.0 } else { self.noun.1 }
    }
}

/// A time; without a zone it is UTC, as crt.sh gives it.
fn utc_time(text: &str) -> Option<OffsetDateTime> {
    parse_py_isoformat(text).or_else(|| parse_py_isoformat(&format!("{text}Z")))
}

/// The recipe's input for one item of a result's media: `{kind, url, sha256, left_out}`.
fn start_of(item: &Value) -> Option<Value> {
    let text = |name: &str| item.get(name).and_then(Value::as_str).filter(|s| !s.is_empty());
    if !matches!(text("kind"), Some("image" | "video")) || text("left_out").is_some() {
        return None;
    }
    text("sha256")
        .map(|sha256| json!({"evidence_sha256": sha256}))
        .or_else(|| text("url").map(|url| json!({"url": url})))
}

/// The hashes of the photos in a result's media that were saved.
fn photos_of(media: &[Value]) -> Vec<String> {
    let mut photos: Vec<String> = Vec::new();
    for item in media.iter().filter(|item| item["kind"] == "image") {
        let start = start_of(item);
        let sha256 = start.as_ref().and_then(|s| s["evidence_sha256"].as_str()).filter(|s| is_sha256(s));
        if let Some(sha256) = sha256.filter(|s| !photos.iter().any(|p| p == s)) {
            photos.push(sha256.to_owned());
        }
    }
    photos
}

pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A list of texts in a fixed order: servers give name servers and statuses in any order.
fn settled(value: Value) -> Value {
    match value {
        Value::Array(mut items) if items.iter().all(Value::is_string) => {
            items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            items.dedup();
            Value::Array(items)
        }
        other => other,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn core008_a_result_keeps_its_key_when_its_rank_and_evidence_change() {
        let w = watch_of("web_search").unwrap();
        let a = w.read(
            &json!({"canonical_url": "https://a.example/", "rank": 1, "title": "A", "evidence_sha256": "x"}),
        );
        let b = w.read(&json!({"canonical_url": "https://a.example/", "rank": 7, "title": "A, again"}));
        assert_eq!(a.unwrap().key, b.unwrap().key);
        assert_eq!(w.read(&json!({"title": "no address"})), None);
    }

    #[test]
    fn core008_the_order_of_a_list_is_no_change() {
        let w = watch_of("ti_rdap").unwrap();
        let a = w.read(&json!({"ldh_name": "a.example", "nameservers": ["ns2.x", "ns1.x"]})).unwrap();
        let b = w.read(&json!({"ldh_name": "a.example", "nameservers": ["ns1.x", "ns2.x"]})).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn ti006_a_certificate_is_named_by_its_names_and_who_issued_it() {
        let title = |names: &[&str], issuer: &str| certificate(&json!({"names": names, "issuer": issuer}));
        assert_eq!(title(&["a.example"], "C=US, O=Let's Encrypt, CN=R11"), "a.example, from Let's Encrypt");
        assert_eq!(
            title(&["a", "b", "c", "d", "e"], "C=US, O=\"Acme, Inc.\", CN=X"),
            "a, b, c and 2 more, from Acme, Inc."
        );
        assert_eq!(title(&["a.example"], "CN=Home CA"), "a.example");
        assert_eq!(certificate(&json!({})), "a certificate without names");
    }

    #[test]
    fn core015_only_photos_and_videos_that_can_be_opened_are_queued() {
        let w = watch_of("capture_channel").unwrap();
        let found = w
            .read(&json!({"key": "c/1", "title": "T", "media": [
                {"kind": "image", "url": "https://a.example/1.jpg", "sha256": "ab"},
                {"kind": "video", "url": "https://v.example/watch", "sha256": null, "left_out": null},
                {"kind": "video", "url": "https://a.example/big.mp4", "left_out": "bigger than 50 MB"},
                {"kind": "audio", "sha256": "cd"},
                {"kind": "file"},
            ]}))
            .unwrap();
        assert_eq!(
            found.media,
            [json!({"evidence_sha256": "ab"}), json!({"url": "https://v.example/watch"})]
        );
    }

    #[test]
    fn core016_the_saved_photos_are_named_once_and_nothing_else_is() {
        let (one, two, clip) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let found = watch_of("capture_channel")
            .unwrap()
            .read(&json!({"key": "c/1", "title": "T", "media": [
                {"kind": "video", "sha256": clip},
                {"kind": "image", "sha256": one},
                {"kind": "image", "sha256": two, "left_out": null},
                {"kind": "image", "sha256": one},
                {"kind": "image", "sha256": "short"},
                {"kind": "image", "url": "https://a.example/3.jpg", "sha256": null},
                {"kind": "image", "sha256": clip, "left_out": "bigger than 50 MB"},
            ]}))
            .unwrap();
        assert_eq!(found.photos, [one, two]);
    }

    #[test]
    fn every_watch_reports_something_and_names_its_fields_once() {
        for w in WATCHES {
            assert!(w.reports.new || w.reports.changed || w.reports.gone, "{}", w.adapter);
            assert_eq!(w.reports.changed, !w.watched.is_empty(), "{}", w.adapter);
            assert!(!w.key.is_empty() && !w.key.iter().any(|k| w.watched.contains(k)), "{}", w.adapter);
        }
        assert!(WATCHES.is_sorted_by_key(|w| w.adapter));
    }
}
