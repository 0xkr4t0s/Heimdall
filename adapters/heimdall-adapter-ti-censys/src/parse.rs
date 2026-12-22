//! Pure parsing (04 §3 rule 2): Censys' record of a host, `{"result": {"resource": Host}}`.

use heimdall_ftm::normalize;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What Censys saw on one address when it last scanned it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostReport {
    pub ip: String,
    /// `AS` and the number.
    pub asn: Option<String>,
    /// Who runs the network.
    pub network: Option<String>,
    /// Where the address is located: a two-letter code.
    pub country_code: Option<String>,
    /// City, province and country in words.
    pub location: Option<String>,
    pub operating_system: Option<String>,
    /// Names whose DNS leads to the address, or that the address gives itself.
    pub names: Vec<String>,
    /// Censys' own labels of the host.
    pub labels: Vec<String>,
    /// By port.
    pub services: Vec<HostService>,
    /// The captured record.
    pub evidence_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HostService {
    pub port: u16,
    pub transport: Option<String>,
    /// e.g. `HTTP`, `SSH`.
    pub protocol: Option<String>,
    /// Vendor, product and version of each program recognised.
    pub software: Vec<String>,
    /// SHA-256 of the certificate it presents.
    pub certificate_sha256: Option<String>,
    pub scanned_at: Option<String>,
}

fn text(object: &Value, key: &str) -> Option<String> {
    let value = object.get(key)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// The list under `key`; Censys gives `null` or nothing for an empty one.
fn list<'a>(object: &'a Value, key: &str) -> &'a [Value] {
    object.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// "nginx 1.24.0", "Apache HTTP Server 2.4".
fn program(attribute: &Value) -> Option<String> {
    let product = text(attribute, "product")?;
    let vendor = text(attribute, "vendor").filter(|v| !product.to_lowercase().contains(&v.to_lowercase()));
    let parts = [vendor, Some(product), text(attribute, "version")];
    Some(parts.into_iter().flatten().collect::<Vec<_>>().join(" "))
}

fn push_new(out: &mut Vec<String>, value: Option<String>) {
    if let Some(value) = value.filter(|v| !out.contains(v)) {
        out.push(value);
    }
}

fn service(raw: &Value) -> Option<HostService> {
    let mut software = Vec::new();
    for attribute in list(raw, "software") {
        push_new(&mut software, program(attribute));
    }
    Some(HostService {
        port: u16::try_from(raw.get("port")?.as_u64()?).ok()?,
        transport: text(raw, "transport_protocol"),
        protocol: text(raw, "protocol").filter(|p| p != "UNKNOWN"),
        software,
        certificate_sha256: raw.get("cert").and_then(|cert| text(cert, "fingerprint_sha256")),
        scanned_at: text(raw, "scan_time"),
    })
}

/// The record of `ip`. One about another address is refused.
pub fn parse_host(raw: &[u8], ip: &str) -> Result<HostReport, String> {
    let answer: Value = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    let host = answer
        .get("result")
        .and_then(|result| result.get("resource"))
        .filter(|host| host.is_object())
        .ok_or("no host in it")?;
    let named = text(host, "ip").and_then(|named| normalize::ip(&named).ok());
    if named.as_deref() != Some(ip) {
        return Err("it is about another address".to_owned());
    }
    let none = Value::Null;
    let part = |key: &str| host.get(key).unwrap_or(&none);
    let (network, location, dns) = (part("autonomous_system"), part("location"), part("dns"));

    let mut names = Vec::new();
    let reverse = dns.get("reverse_dns").unwrap_or(&none);
    for name in list(reverse, "names").iter().chain(list(dns, "names")) {
        push_new(&mut names, name.as_str().and_then(|name| normalize::domain(name).ok()));
    }
    let mut labels = Vec::new();
    for label in list(host, "labels") {
        push_new(&mut labels, text(label, "value"));
    }
    let mut services: Vec<HostService> = list(host, "services").iter().filter_map(service).collect();
    services.sort();
    let place: Vec<String> =
        ["city", "province", "country"].iter().filter_map(|key| text(location, key)).collect();
    Ok(HostReport {
        ip: ip.to_owned(),
        asn: network.get("asn").and_then(Value::as_u64).filter(|n| *n > 0).map(|n| format!("AS{n}")),
        network: ["organization", "description", "name"].iter().find_map(|key| text(network, key)),
        country_code: text(location, "country_code"),
        location: (!place.is_empty()).then(|| place.join(", ")),
        operating_system: program(part("operating_system")),
        names,
        labels,
        services,
        evidence_sha256: None,
    })
}

/// A refused request's reason: Censys answers with an RFC 9457 problem document, or, for a refused
/// token, `{"error": {"message"}}`.
pub fn parse_refusal(raw: &[u8]) -> String {
    let answer: Value = serde_json::from_slice(raw).unwrap_or_default();
    let message = text(&answer, "detail")
        .or_else(|| text(&answer["error"], "message"))
        .or_else(|| text(&answer["error"], "reason"))
        .or_else(|| text(&answer, "title"))
        .unwrap_or_else(|| "no reason given".to_owned());
    message.chars().take(200).collect()
}
