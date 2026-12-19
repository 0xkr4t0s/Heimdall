//! Pure parsing for `ti_rdap` (04 §3 rule 2): the IANA bootstrap file (RFC 9224) and RDAP domain
//! responses (RFC 9083). No I/O, so tests run on fixtures. Port of `ti_rdap/parse.py`.
//!
//! The reference walks the decoded JSON as Python values, so this walks [`Py`] the same way: a
//! string where a list was expected is iterated by character, a dict by its keys, and a number there
//! raises Python's `TypeError`, which the reference doesn't catch in `parse_domain` (it ends the run
//! as an internal error). Here that is [`ParseFailure::Crash`].

use std::collections::HashMap;
use std::sync::LazyLock;

use heimdall_adapter_sdk::pystr;
use regex::Regex;
use serde::{Deserialize, Serialize};

use heimdall_adapter_sdk::pyjson::PyJson as Py;

/// Placeholders registries and registrars put where contact data is withheld (GDPR redaction,
/// privacy services). A value matching any of these says nothing about who holds the domain.
static REDACTED: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(
        r"(?i)redact|privacy|withheld|not disclosed|non-public|data protected|gdpr|masked|proxy|please query|statutory",
    )
    .unwrap()
});

/// Python's `re.IGNORECASE` also takes `İ` (U+0130) and `ı` (U+0131) for `i`, which Unicode case
/// folding (Rust's `(?i)`) doesn't; they are read as `i` before the pattern looks.
fn is_redacted(value: &str) -> bool {
    if value.contains(['\u{130}', '\u{131}']) {
        REDACTED.is_match(&value.replace(['\u{130}', '\u{131}'], "i"))
    } else {
        REDACTED.is_match(value)
    }
}

/// `parse_domain` failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseFailure {
    /// The reference's `ParseError`, with its message.
    #[error("{0}")]
    Parse(String),
    /// A Python exception the reference doesn't catch (`TypeError: 'int' object is not iterable`).
    #[error("{0}")]
    Crash(String),
}

/// A contact entity of the record (RFC 9083 §5.1), with only what isn't redacted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub handle: Option<String>,
    pub name: Option<String>,
    pub org: Option<String>,
    pub email: Option<String>,
    /// ISO code when the address carries one, else the country name.
    pub country: Option<String>,
}

impl Contact {
    pub fn known(&self) -> bool {
        self.name.as_deref().is_some_and(|s| !s.is_empty())
            || self.org.as_deref().is_some_and(|s| !s.is_empty())
    }
}

/// An RDAP domain object, as the run reports it (`RdapDomain`; the result each answer gives).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RdapDomain {
    pub ldh_name: String,
    pub handle: Option<String>,
    pub status: Vec<String>,
    pub registered_at: Option<String>,
    pub expires_at: Option<String>,
    pub changed_at: Option<String>,
    pub nameservers: Vec<String>,
    pub dnssec: Option<bool>,
    pub registrar: Option<String>,
    pub registrar_iana_id: Option<String>,
    pub abuse_email: Option<String>,
    pub registrant: Option<Contact>,
    /// The registrar's own RDAP record of the domain, if linked.
    pub registrar_url: Option<String>,
    pub source_url: String,
}

// ---------- bootstrap ----------

/// Label suffix (a TLD, lower-case) → its RDAP base URLs, HTTPS first.
pub type Services = HashMap<String, Vec<String>>;

/// `value[index]` for an int index, with Python's errors (as `bootstrap_services` reports them).
fn index(value: &Py, i: usize) -> Result<Py, String> {
    match value {
        Py::List(items) => items.get(i).cloned().ok_or_else(|| "list index out of range".to_owned()),
        Py::Str(s) => s
            .chars()
            .nth(i)
            .map(|c| Py::str(c.to_string()))
            .ok_or_else(|| "string index out of range".to_owned()),
        // A JSON object's keys are strings, so an int key is never there: `KeyError(0)`.
        Py::Dict(_) => Err(i.to_string()),
        other => Err(format!("'{}' object is not subscriptable", other.type_name())),
    }
}

/// `data["services"]`, with Python's errors.
fn services_of(data: &Py) -> Result<Py, String> {
    match data {
        Py::Dict(_) => data.get("services").cloned().ok_or_else(|| "'services'".to_owned()),
        Py::List(_) => Err("list indices must be integers or slices, not str".to_owned()),
        Py::Str(_) => Err("string indices must be integers, not 'str'".to_owned()),
        other => Err(format!("'{}' object is not subscriptable", other.type_name())),
    }
}

/// `bootstrap_services(data)`: the TLD → base URLs map, or the reference's `ParseError` message.
pub fn bootstrap_services(data: &Py) -> Result<Services, String> {
    let wrap = |e: String| format!("not an RDAP bootstrap file: {e}");
    let services = services_of(data).map_err(wrap)?;
    let mut out = Services::new();
    for entry in services.iterate().map_err(wrap)? {
        let suffixes = index(&entry, 0).map_err(wrap)?;
        let urls = index(&entry, 1).map_err(wrap)?;
        let mut ranked: Vec<String> = urls.iterate().map_err(wrap)?.iter().map(Py::py_str).collect();
        // `sorted(key=lambda u: not u.startswith("https://"))`: stable, HTTPS first.
        ranked.sort_by_key(|u| !u.starts_with("https://"));
        for suffix in suffixes.iterate().map_err(wrap)? {
            let key = suffix.py_str().to_lowercase();
            out.insert(key.trim_matches('.').to_owned(), ranked.clone());
        }
    }
    Ok(out)
}

/// The base URLs for a domain: the longest label suffix the bootstrap lists (RFC 9224 §4).
pub fn base_urls(services: &Services, domain: &str) -> Vec<String> {
    let lower = domain.to_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    for i in 0..labels.len() {
        if let Some(urls) = services.get(&labels[i..].join("."))
            && !urls.is_empty()
        {
            return urls.clone();
        }
    }
    Vec::new()
}

pub fn domain_url(base: &str, domain: &str) -> String {
    format!("{}/domain/{domain}", base.trim_end_matches('/'))
}

// ---------- domain responses ----------

/// `_clean`: text with its whitespace collapsed, unless empty or a redaction placeholder.
fn clean(value: Option<&Py>) -> Option<String> {
    let text = value?.as_str()?;
    let text = pystr::strip(&pystr::collapse_space(text)).to_owned();
    (!text.is_empty() && !is_redacted(&text)).then_some(text)
}

/// `_vcard`: the first value of each vCard property (jCard, RFC 7095) as (parameters, value).
fn vcard(entity: &Py) -> HashMap<String, (Py, Py)> {
    let mut out = HashMap::new();
    let Some(Py::List(card)) = entity.get("vcardArray") else { return out };
    let [_, Py::List(props)] = card.as_slice() else { return out };
    for prop in props {
        if let Py::List(parts) = prop
            && parts.len() >= 4
            && let Py::Str(name) = &parts[0]
        {
            let params =
                if matches!(parts[1], Py::Dict(_)) { parts[1].clone() } else { Py::Dict(Vec::new()) };
            out.entry(name.to_lowercase()).or_insert((params, parts[3].clone()));
        }
    }
    out
}

fn contact(entity: &Py) -> Contact {
    let card = vcard(entity);
    let value = |name: &str| card.get(name).map(|(_, v)| v);
    let email = clean(value("email"));
    let mut country = None;
    if let Some((params, adr)) = card.get("adr") {
        match params.get("cc") {
            Some(Py::Str(cc)) if !pystr::strip(cc).is_empty() => country = Some(pystr::strip(cc).to_owned()),
            _ => {
                if let Py::List(parts) = adr
                    && parts.len() >= 7
                {
                    country = clean(Some(&parts[6]));
                }
            }
        }
    }
    Contact {
        handle: clean(entity.get("handle")),
        name: clean(value("fn")),
        org: clean(value("org")),
        email: email.filter(|e| e.contains('@')),
        country,
    }
}

/// Every entity of the record, nested ones (a registrar's abuse contact) included, breadth first.
fn entities(data: &Py) -> Result<Vec<Py>, ParseFailure> {
    let crash = |e: String| ParseFailure::Crash(format!("TypeError: {e}"));
    let mut out = Vec::new();
    let mut stack: std::collections::VecDeque<Py> =
        data.get("entities").unwrap_or(&Py::Null).iterate_or_empty().map_err(crash)?.into();
    while let Some(entity) = stack.pop_front() {
        if matches!(entity, Py::Dict(_)) {
            stack.extend(entity.get("entities").unwrap_or(&Py::Null).iterate_or_empty().map_err(crash)?);
            out.push(entity);
        }
    }
    Ok(out)
}

fn with_role<'a>(entities: &'a [Py], role: &str) -> Option<&'a Py> {
    entities.iter().find(|entity| match entity.get("roles") {
        Some(Py::List(roles)) => roles.iter().any(|r| r.as_str() == Some(role)),
        _ => false,
    })
}

/// The registrar's RDAP record of this domain: a `related` link to RDAP JSON on another URL.
pub fn registrar_link(data: &Py, own_url: &str) -> Result<Option<String>, ParseFailure> {
    let links = data
        .get("links")
        .unwrap_or(&Py::Null)
        .iterate_or_empty()
        .map_err(|e| ParseFailure::Crash(format!("TypeError: {e}")))?;
    for link in &links {
        if !matches!(link, Py::Dict(_)) {
            continue;
        }
        let str_of = |key: &str| link.get(key).and_then(Py::as_str);
        if let Some(href) = str_of("href")
            && str_of("rel") == Some("related")
            && str_of("type") == Some("application/rdap+json")
            && href.starts_with("https://")
            && href.contains("/domain/")
            && href.trim_end_matches('/') != own_url.trim_end_matches('/')
        {
            return Ok(Some(href.to_owned()));
        }
    }
    Ok(None)
}

/// An RDAP domain object. `Parse` for anything else (an error object, another object class, a
/// record without its name).
pub fn parse_domain(data: &Py, source_url: &str) -> Result<RdapDomain, ParseFailure> {
    let crash = |e: String| ParseFailure::Crash(format!("TypeError: {e}"));
    if !matches!(data, Py::Dict(_)) || data.get("objectClassName").and_then(Py::as_str) != Some("domain") {
        return Err(ParseFailure::Parse("not an RDAP domain object".to_owned()));
    }
    let name = match data.get("ldhName") {
        Some(Py::Str(name)) if !pystr::strip(name).is_empty() => name,
        _ => return Err(ParseFailure::Parse("RDAP domain object without ldhName".to_owned())),
    };
    let get = |key: &str| data.get(key).unwrap_or(&Py::Null);
    let mut out = RdapDomain {
        ldh_name: pystr::strip(name).trim_end_matches('.').to_lowercase(),
        source_url: source_url.to_owned(),
        ..RdapDomain::default()
    };
    out.handle = clean(data.get("handle"));
    out.status = get("status")
        .iterate_or_empty()
        .map_err(crash)?
        .into_iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect();
    for event in get("events").iterate_or_empty().map_err(crash)? {
        if !matches!(event, Py::Dict(_)) {
            continue;
        }
        let action = event.get("eventAction").map_or_else(String::new, Py::py_str).to_lowercase();
        let field = match action.as_str() {
            "registration" => &mut out.registered_at,
            "expiration" => &mut out.expires_at,
            "last changed" => &mut out.changed_at,
            _ => continue,
        };
        if let Some(Py::Str(date)) = event.get("eventDate")
            && field.is_none()
        {
            *field = Some(date.to_string());
        }
    }
    let mut nameservers: Vec<String> = get("nameservers")
        .iterate_or_empty()
        .map_err(crash)?
        .iter()
        .filter_map(|ns| match ns.get("ldhName") {
            Some(Py::Str(n)) => Some(pystr::strip(n).trim_end_matches('.').to_lowercase()),
            _ => None,
        })
        .collect();
    nameservers.sort();
    nameservers.dedup();
    out.nameservers = nameservers;
    if let Some(Py::Bool(signed)) = data.get("secureDNS").and_then(|s| s.get("delegationSigned")) {
        out.dnssec = Some(*signed);
    }

    let entities = entities(data)?;
    if let Some(registrar) = with_role(&entities, "registrar") {
        let c = contact(registrar);
        out.registrar = c.org.filter(|s| !s.is_empty()).or(c.name);
        for public_id in registrar.get("publicIds").unwrap_or(&Py::Null).iterate_or_empty().map_err(crash)? {
            if public_id.get("type").and_then(Py::as_str) == Some("IANA Registrar ID") {
                out.registrar_iana_id = Some(public_id.get("identifier").unwrap_or(&Py::Null).py_str());
            }
        }
    }
    if let Some(abuse) = with_role(&entities, "abuse") {
        out.abuse_email = contact(abuse).email;
    }
    if let Some(registrant) = with_role(&entities, "registrant") {
        let c = contact(registrant);
        out.registrant = c.known().then_some(c);
    }
    out.registrar_url = registrar_link(data, source_url)?;
    Ok(out)
}
