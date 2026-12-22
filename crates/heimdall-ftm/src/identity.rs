//! Entity IDs and cross-case fingerprints (03 §3). Port of `heimdall.graph.identity`.
//!
//! An entity with a strong identifier gets `hd-` + SHA-1 of (case, schema, normalised identifier),
//! so the same thing emitted twice in a case lands on the same ID. One without gets
//! `hd-u-<ulid>`. The fingerprint drops the case and uses the schema *family* (`Company`,
//! `Organization` and `PublicBody` are all `LegalEntity`), so GRAPH-006 can find the same thing
//! across cases.
//!
//! Identifiers that reference another entity (an `HdDnsRecord`'s domain, an `HdMediaFrame`'s
//! video, an `HdUsesCertificate`'s domain and certificate, the two ends of an `HdResolvesTo` or a
//! role-bearing `UnknownLink`, an `HdGeolocation`'s subject) use that entity's ID, which is
//! case-scoped, so their fingerprints only match within a case.

use heimdall_core::canonical::canonical_json;
use heimdall_core::ids::new_id;
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::model::model;
use crate::normalize::{self as n, NormalizationError};
use crate::props::Props;
use crate::pystr::{self, repr, strip};

/// A normalised strong identifier: one part, or two or three for a compound one.
pub type Key = Vec<String>;
type KeyResult = Result<Option<Key>, NormalizationError>;
type Rule = fn(&str) -> Result<String, NormalizationError>;

/// Why an entity has no ID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    /// The model has no such schema (Python raises `KeyError`).
    #[error("no such schema: {0}")]
    UnknownSchema(String),
    /// The strong identifier is malformed, so a bad value never silently becomes an unkeyed entity.
    #[error(transparent)]
    Normalization(#[from] NormalizationError),
}

fn first<'a>(props: &'a Props, name: &str) -> Option<&'a str> {
    props.get(name).iter().map(|item| strip(item)).find(|item| !item.is_empty())
}

fn plain(value: &str) -> Result<String, NormalizationError> {
    Ok(strip(value).to_owned())
}

fn folded(value: &str) -> Result<String, NormalizationError> {
    Ok(pystr::casefold(&pystr::squash(value)))
}

fn one(props: &Props, prop: &str, rule: Rule) -> KeyResult {
    first(props, prop).map(|value| Ok(vec![rule(value)?])).transpose()
}

fn pair(props: &Props, (a, a_rule): (&str, Rule), (b, b_rule): (&str, Rule)) -> KeyResult {
    match (first(props, a), first(props, b)) {
        (Some(a), Some(b)) => Ok(Some(vec![a_rule(a)?, b_rule(b)?])),
        _ => Ok(None),
    }
}

/// DNS values that are host names normalise as domains, addresses as IPs; anything else (TXT, ...)
/// as found.
fn dns_record(props: &Props) -> KeyResult {
    let (Some(domain_id), Some(rrtype), Some(value)) =
        (first(props, "domain"), first(props, "rrtype"), first(props, "value"))
    else {
        return Ok(None);
    };
    let rrtype = pystr::upper(rrtype);
    let value = match rrtype.as_str() {
        "A" | "AAAA" => n::ip(value)?,
        // MX: "10 mail.example.com"
        "CNAME" | "NS" | "PTR" | "MX" | "DNAME" => n::domain(pystr::split(value).last().unwrap_or_default())?,
        _ => value.to_owned(),
    };
    Ok(Some(vec![domain_id.to_owned(), rrtype, value]))
}

/// An `UnknownLink` with a role (e.g. a domain's "registrant") is one link per (subject, object,
/// role), so stating it again adds statements, not another link. One without a role has no key.
fn role_link(props: &Props) -> KeyResult {
    match (first(props, "subject"), first(props, "object"), first(props, "role")) {
        (Some(subject), Some(object), Some(role)) => {
            Ok(Some(vec![subject.to_owned(), object.to_owned(), folded(role)?]))
        }
        _ => Ok(None),
    }
}

/// Two accounts that share an avatar are one link whichever is named first (INV-003).
fn same_avatar(props: &Props) -> KeyResult {
    let mut key = pair(props, ("subject", plain), ("object", plain))?;
    if let Some(ends) = &mut key {
        ends.sort();
    }
    Ok(key)
}

fn web_result(props: &Props) -> KeyResult {
    let url = first(props, "canonicalUrl").or_else(|| first(props, "url"));
    Ok(url.map(|url| vec![n::canonical_url(url)]))
}

/// Python's `str(int(float(text)))`: the offset as a whole number, cut towards zero.
fn whole_number(text: &str) -> Option<String> {
    let float = pystr::parse_float(text).filter(|float| float.is_finite())?.trunc();
    Some(if float == 0.0 { "0".to_owned() } else { format!("{float:.0}") })
}

fn media_frame(props: &Props) -> KeyResult {
    let (Some(media), Some(offset)) = (first(props, "sourceMedia"), first(props, "offsetMs")) else {
        return Ok(None);
    };
    // An infinite offset is an `OverflowError` in Python; here it is this error too.
    let offset_ms = whole_number(offset)
        .ok_or_else(|| NormalizationError(format!("not an offset in ms: {}", repr(offset))))?;
    Ok(Some(vec![media.to_owned(), offset_ms]))
}

fn vessel(props: &Props) -> KeyResult {
    match (first(props, "imoNumber"), first(props, "mmsi")) {
        (None, None) => Ok(None),
        (imo_number, mmsi_number) => Ok(Some(vec![n::vessel(imo_number, mmsi_number)?])),
    }
}

fn legal_entity(props: &Props) -> KeyResult {
    let lei_code = first(props, "leiCode");
    let (jurisdiction, number) = (first(props, "jurisdiction"), first(props, "registrationNumber"));
    if lei_code.is_none() && (jurisdiction.is_none() || number.is_none()) {
        return Ok(None);
    }
    Ok(Some(vec![n::company(jurisdiction, number, lei_code)?]))
}

/// How one schema's strong identifier is read from its properties.
#[derive(Debug, Clone, Copy)]
pub struct StrongId {
    pub schema: &'static str,
    /// The schema the fingerprint is made under.
    pub family: &'static str,
    key: fn(&Props) -> KeyResult,
}

impl StrongId {
    /// The normalised identifier in these properties, `None` when they lack it.
    pub fn key(&self, props: &Props) -> Result<Option<Key>, NormalizationError> {
        (self.key)(props)
    }
}

const fn strong(schema: &'static str, key: fn(&Props) -> KeyResult) -> StrongId {
    StrongId { schema, family: schema, key }
}

const fn legal(schema: &'static str) -> StrongId {
    StrongId { schema, family: "LegalEntity", key: legal_entity }
}

/// The schemata that have a strong identifier.
pub const STRONG_IDS: [StrongId; 22] = [
    // Heimdall extensions (03 §2.2)
    strong("HdDomain", |p| one(p, "name", n::domain)),
    strong("HdIpAddress", |p| one(p, "ipAddress", n::ip)),
    strong("HdCertificate", |p| one(p, "sha256", n::sha256_hex)),
    strong("HdDnsRecord", dns_record),
    strong("HdResolvesTo", |p| pair(p, ("domain", plain), ("ipAddress", plain))),
    strong("HdBreach", |p| pair(p, ("source", n::platform), ("name", folded))),
    strong("HdWebResult", web_result),
    strong("HdMediaFrame", media_frame),
    strong("HdProfileLink", |p| pair(p, ("account", plain), ("page", plain))),
    strong("HdSameAvatar", same_avatar),
    strong("HdOnionService", |p| one(p, "onionAddress", n::onion)),
    strong("HdConflictEvent", |p| pair(p, ("source", n::platform), ("sourceEventId", plain))),
    strong("HdAirplane", |p| one(p, "icao24", n::icao24)),
    strong("HdGeolocation", |p| pair(p, ("subject", plain), ("investigation", plain))),
    strong("HdUsesCertificate", |p| pair(p, ("domain", plain), ("certificate", plain))),
    // FtM core
    strong("UserAccount", |p| pair(p, ("service", n::platform), ("username", n::username_canonical))),
    strong("Vessel", vessel),
    strong("UnknownLink", role_link),
    legal("LegalEntity"),
    legal("Company"),
    legal("Organization"),
    legal("PublicBody"),
];

/// The strong identifier rule of a schema, by its exact name: a schema doesn't inherit one.
pub fn strong_id(schema: &str) -> Option<&'static StrongId> {
    STRONG_IDS.iter().find(|strong| strong.schema == schema)
}

/// The normalised strong identifier, or `None` when the schema has none or the props lack it.
pub fn strong_key(schema: &str, props: &Props) -> Result<Option<Key>, IdentityError> {
    if model().get(schema).is_none() {
        return Err(IdentityError::UnknownSchema(schema.to_owned()));
    }
    Ok(strong_id(schema).map(|strong| strong.key(props)).transpose()?.flatten())
}

fn sha1(parts: impl IntoIterator<Item = String>) -> String {
    let list = Value::Array(parts.into_iter().map(Value::String).collect());
    hex::encode(Sha1::digest(canonical_json(&list).as_bytes()))
}

/// `hd-<sha1>` for an entity with a strong identifier, otherwise a fresh `hd-u-<ulid>`.
pub fn entity_id(case_id: &str, schema: &str, props: &Props) -> Result<String, IdentityError> {
    Ok(match strong_key(schema, props)? {
        Some(key) => format!("hd-{}", sha1([case_id.to_owned(), schema.to_owned()].into_iter().chain(key))),
        None => format!("hd-u-{}", new_id()),
    })
}

/// `hd-r-<sha1>`: the ID of an entity that has no strong identifier but comes from a source's own
/// numbered record (an officer of a company register, one appointment). The same record read again
/// lands on the same entity. It says nothing across sources or cases, so it gives no fingerprint:
/// two records of one person stay two entities until they are merged.
pub fn record_id(case_id: &str, schema: &str, source: &str, record: &str) -> String {
    format!("hd-r-{}", sha1([case_id, schema, source, record].map(str::to_owned)))
}

/// The number a company has in its country's register, as [`n::company`] writes it without an LEI
/// (`gb:00445790`), whether or not an LEI is known too. `None` without a usable pair.
pub fn register_number(props: &Props) -> Option<String> {
    n::company(Some(first(props, "jurisdiction")?), Some(first(props, "registrationNumber")?), None).ok()
}

/// Whether numbers in this register are given out once for the whole country, so that (jurisdiction,
/// number) names one company (03 §3). German numbers repeat between courts, and American, Canadian and
/// Emirati ones between states.
pub fn numbers_are_national(jurisdiction: &str) -> bool {
    !matches!(jurisdiction, "de" | "us" | "ca" | "ae") && !jurisdiction.contains('-')
}

/// Case-independent SHA-1 of (schema family, strong identifier); `None` without one.
pub fn fingerprint(schema: &str, props: &Props) -> Result<Option<String>, IdentityError> {
    let Some(key) = strong_key(schema, props)? else { return Ok(None) };
    let family = strong_id(schema).map_or(schema, |strong| strong.family);
    Ok(Some(sha1([family.to_owned()].into_iter().chain(key))))
}
