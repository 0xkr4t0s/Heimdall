//! Answers to facts, without I/O: DNS answers in the resolvers' JSON format, Team Cymru's TXT
//! records, and ipapi.is's description of an address.

use std::net::IpAddr;

use serde::Serialize;
use serde_json::{Map, Value};

pub const A: u64 = 1;
pub const PTR: u64 = 12;
pub const TXT: u64 = 16;
pub const AAAA: u64 = 28;

// ---------- questions ----------

/// The address as reverse DNS spells it, without a zone: `31.108.90.216`, or 32 nibbles for IPv6.
fn reversed(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            format!("{d}.{c}.{b}.{a}")
        }
        IpAddr::V6(ip) => {
            let hex = format!("{:032x}", u128::from(ip));
            hex.chars().rev().map(String::from).collect::<Vec<_>>().join(".")
        }
    }
}

/// The name that holds an address's PTR records.
pub fn reverse_name(ip: IpAddr) -> String {
    let zone = if ip.is_ipv4() { "in-addr.arpa" } else { "ip6.arpa" };
    format!("{}.{zone}", reversed(ip))
}

/// The name whose TXT records say which network announces an address (Team Cymru).
pub fn origin_name(ip: IpAddr) -> String {
    let zone = if ip.is_ipv4() { "origin.asn.cymru.com" } else { "origin6.asn.cymru.com" };
    format!("{}.{zone}", reversed(ip))
}

// ---------- DNS answers ----------

/// The records of one type in a JSON DNS answer. A name that doesn't exist has none.
pub fn dns_records(raw: &[u8], rrtype: u64) -> Result<Vec<String>, DnsFailure> {
    let answer: Value = serde_json::from_slice(raw).map_err(|_| DnsFailure::NotDns)?;
    let status = answer.get("Status").and_then(Value::as_u64).ok_or(DnsFailure::NotDns)?;
    match status {
        0 | 3 => {}
        2 => return Err(DnsFailure::Refused("SERVFAIL".to_owned())),
        5 => return Err(DnsFailure::Refused("REFUSED".to_owned())),
        code => return Err(DnsFailure::Refused(format!("rcode {code}"))),
    }
    let records = answer.get("Answer").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    Ok(records
        .iter()
        .filter(|r| r.get("type").and_then(Value::as_u64) == Some(rrtype))
        .filter_map(|r| r.get("data").and_then(Value::as_str))
        .map(|data| if rrtype == TXT { txt(data) } else { data.trim().to_owned() })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsFailure {
    /// The answer isn't JSON of the shape the resolvers give.
    NotDns,
    /// The resolver answered, with this response code.
    Refused(String),
}

/// A TXT record's text. Cloudflare gives its strings quoted (`"a" "b"`), Google may give them bare.
fn txt(data: &str) -> String {
    let data = data.trim();
    if !data.starts_with('"') {
        return data.to_owned();
    }
    let (mut out, mut inside) = (String::new(), false);
    let mut chars = data.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => inside = !inside,
            '\\' if inside => out.extend(chars.next()),
            c if inside => out.push(c),
            _ => {}
        }
    }
    out
}

// ---------- the announcing network ----------

/// A network that announces the address (an autonomous system).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Network {
    /// `AS23028`.
    pub asn: String,
    /// As its registry lists it, e.g. `TEAM-CYMRU - Team Cymru Inc., US`.
    pub name: Option<String>,
    /// The announced prefix the address is in.
    pub prefix: Option<String>,
    pub registry: Option<String>,
    /// Where the registry lists the prefix's holder, which isn't where the address is used.
    pub registry_country: Option<String>,
    pub allocated: Option<String>,
}

fn columns(record: &str) -> Vec<Option<String>> {
    record.split('|').map(|c| Some(c.trim().to_owned()).filter(|c| !c.is_empty())).collect()
}

fn as_number(text: &str) -> Option<String> {
    let digits = text.trim().trim_start_matches(['A', 'S', 'a', 's']);
    digits.parse::<u32>().ok().filter(|n| *n > 0).map(|n| format!("AS{n}"))
}

/// The networks in Team Cymru's origin records (`23028 | 216.90.108.0/24 | US | arin | 1998-09-25`).
/// Of several prefixes the most specific one is what routers follow; it can have several origins.
pub fn origins(records: &[String]) -> Vec<Network> {
    let mut best: Vec<Network> = Vec::new();
    let mut longest = 0;
    for record in records {
        let mut cells = columns(record).into_iter();
        let mut next = || cells.next().flatten();
        let (numbers, prefix) = (next().unwrap_or_default(), next());
        let (registry_country, registry, allocated) = (next(), next(), next());
        let Some(length) =
            prefix.as_deref().and_then(|p| p.rsplit_once('/')).and_then(|(_, n)| n.parse::<u8>().ok())
        else {
            continue;
        };
        if length < longest {
            continue;
        }
        if length > longest {
            best.clear();
            longest = length;
        }
        for asn in numbers.split_whitespace().filter_map(as_number) {
            if best.iter().all(|n| n.asn != asn) {
                best.push(Network {
                    asn,
                    name: None,
                    prefix: prefix.clone(),
                    registry: registry.clone(),
                    registry_country: registry_country.clone(),
                    allocated: allocated.clone(),
                });
            }
        }
    }
    best
}

/// The name in an AS record (`23028 | US | arin | 2002-01-04 | TEAM-CYMRU - Team Cymru Inc., US`).
pub fn as_name(records: &[String]) -> Option<String> {
    // The name comes last and may hold a bar itself.
    let name = records.first()?.splitn(5, '|').nth(4)?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

// ---------- the owner ----------

/// Who holds the block the address is in, as the registries' records name them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Holder {
    pub name: Option<String>,
    /// `hosting`, `isp`, `education`, `government`, `banking` or `business`.
    pub kind: Option<String>,
    pub domain: Option<String>,
    pub range: Option<String>,
    pub abuse_email: Option<String>,
}

/// Where the address is probably used. An estimate, often only right to the country.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Location {
    pub country: Option<String>,
    pub country_code: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub accuracy: Option<String>,
}

/// What ipapi.is says about an address. Without a key it leaves the kind of network out.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Owner {
    pub holder: Option<Holder>,
    pub hosting_provider: Option<String>,
    /// Whether it is a hosting provider's address; `None` when the answer doesn't say.
    pub is_hosting: Option<bool>,
    /// What else the source calls the address: `vpn`, `tor`, `proxy`, `mobile`, ...
    pub flags: Vec<String>,
    pub location: Option<Location>,
    /// Its own word on the announcing network, used when DNS gave none.
    pub network: Option<Network>,
}

const FLAGS: [&str; 8] = ["vpn", "tor", "proxy", "mobile", "satellite", "anycast", "crawler", "abuser"];

fn text(object: &Map<String, Value>, key: &str) -> Option<String> {
    let value = object.get(key)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn number(object: &Map<String, Value>, key: &str) -> Option<f64> {
    match object.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

/// Reads an answer about `ip`, with a key (nested objects) or without one (a flat, shorter form).
pub fn owner(raw: &[u8], ip: IpAddr) -> Result<Owner, String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|_| "not JSON".to_owned())?;
    let top = answer.as_object().ok_or("not an object")?;
    if let Some(error) = text(top, "error") {
        return Err(error);
    }
    match text(top, "ip").and_then(|t| t.parse::<IpAddr>().ok()) {
        Some(about) if about == ip => {}
        _ => return Err(format!("not about {ip}")),
    }
    let part = |key: &str| top.get(key).and_then(Value::as_object);

    let holder = match top.get("company") {
        Some(Value::Object(c)) => Some(Holder {
            name: text(c, "name"),
            kind: text(c, "type"),
            domain: text(c, "domain"),
            range: text(c, "network"),
            abuse_email: part("abuse").and_then(|a| text(a, "email")),
        }),
        _ => text(top, "company").map(|name| Holder { name: Some(name), ..Holder::default() }),
    }
    .filter(|h| *h != Holder::default());

    let hosting_provider = part("datacenter").and_then(|d| text(d, "datacenter")).or_else(|| {
        holder.as_ref().filter(|h| h.kind.as_deref() == Some("hosting")).and_then(|h| h.name.clone())
    });
    let is_hosting = match (top.get("is_datacenter").and_then(Value::as_bool), &hosting_provider) {
        (_, Some(_)) => Some(true),
        (said, None) => said,
    };
    // A crawler is given by name, the others as true.
    let flagged = |v: &Value| v.as_bool().unwrap_or(v.as_str().is_some_and(|s| !s.is_empty()));
    let flags = FLAGS
        .iter()
        .filter(|flag| top.get(&format!("is_{flag}")).is_some_and(flagged))
        .map(|flag| (*flag).to_owned())
        .collect();

    let location = Some(match part("location") {
        Some(l) => Location {
            country: text(l, "country"),
            country_code: text(l, "country_code"),
            region: text(l, "state"),
            city: text(l, "city"),
            latitude: number(l, "latitude"),
            longitude: number(l, "longitude"),
            accuracy: text(l, "accuracy"),
        },
        None => Location {
            country: text(top, "country"),
            region: text(top, "region"),
            city: text(top, "city"),
            latitude: number(top, "lat"),
            longitude: number(top, "lon"),
            ..Location::default()
        },
    })
    .filter(|l| *l != Location::default());

    let network = match top.get("asn") {
        Some(Value::Object(a)) => a.get("asn").and_then(asn_of).map(|asn| Network {
            asn,
            name: text(a, "org").or_else(|| text(a, "descr")),
            prefix: text(a, "route"),
            registry: text(a, "rir").map(|r| r.to_lowercase()),
            registry_country: text(a, "country").map(|c| c.to_uppercase()),
            allocated: text(a, "created"),
        }),
        other => other.and_then(asn_of).map(|asn| Network {
            asn,
            // `AS36352 HostPapa`
            name: other
                .and_then(Value::as_str)
                .and_then(|s| s.trim().split_once(char::is_whitespace))
                .map(|(_, name)| name.trim().to_owned()),
            prefix: None,
            registry: None,
            registry_country: None,
            allocated: None,
        }),
    };
    Ok(Owner { holder, hosting_provider, is_hosting, flags, location, network })
}

/// `36352`, `"36352"`, `"AS36352"` or `"AS36352 HostPapa"`.
fn asn_of(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => as_number(&n.to_string()),
        Value::String(s) => as_number(s.split_whitespace().next()?),
        _ => None,
    }
}
