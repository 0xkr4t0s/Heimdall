//! `domain_pivot` (TI-001): what a domain leads to. Its records, registration and certificates;
//! then the records of the subdomains the certificates name; then what is known of the addresses
//! they resolve to.

use heimdall_adapter_sdk::InputError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::recipe::{Plan, Recipe, Seen, Want, in_range, read, unique};

pub const DNS: &str = "ti_dns";
pub const RDAP: &str = "ti_rdap";
pub const CERTIFICATES: &str = "ti_crtsh";
/// Passive DNS (W2.14).
pub const PASSIVE_DNS: &str = "ti_pdns_*";
/// Enrichment of an address: network, place, hosting (W2.14).
pub const ADDRESSES: &str = "ti_ip_*";

/// Record types asked of a subdomain: where it points is all the next step needs.
const SUBDOMAIN_TYPES: [&str; 3] = ["A", "AAAA", "CNAME"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    domain: String,
    #[serde(default = "subdomains")]
    max_subdomains: u32,
    #[serde(default = "addresses")]
    max_addresses: u32,
}

fn subdomains() -> u32 {
    25
}

fn addresses() -> u32 {
    20
}

pub struct DomainPivot;

impl Recipe for DomainPivot {
    fn name(&self) -> &'static str {
        "domain_pivot"
    }

    fn title(&self) -> &'static str {
        "Domain pivot"
    }

    fn summary(&self) -> &'static str {
        "Looks up a domain's records, registration and certificates, then the subdomains they name and the addresses behind them."
    }

    fn steps(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("domain", "Records, registration and certificates"),
            ("subdomains", "Records of its subdomains"),
            ("addresses", "The addresses behind them"),
        ]
    }

    fn tools(&self) -> &'static [&'static str] {
        &[DNS, RDAP, CERTIFICATES, PASSIVE_DNS, ADDRESSES]
    }

    fn first_tools(&self) -> &'static [&'static str] {
        &[DNS, RDAP, CERTIFICATES, PASSIVE_DNS]
    }

    fn reads(&self) -> &'static [&'static str] {
        &["CtSubdomain", "DnsRecord"]
    }

    fn starts_from(&self) -> &'static [(&'static str, &'static str)] {
        &[("HdDomain", "domain")]
    }

    fn input_schema(&self) -> Value {
        json!({
            "title": "Domain pivot",
            "type": "object",
            "properties": {
                "domain": {"type": "string", "title": "Domain", "minLength": 1, "maxLength": 253},
                "max_subdomains": {
                    "type": "integer", "title": "Subdomains to look up, newest certificate first",
                    "default": 25, "minimum": 0, "maximum": 50,
                },
                "max_addresses": {
                    "type": "integer", "title": "Addresses to look up",
                    "default": 20, "minimum": 0, "maximum": 40,
                },
            },
            "required": ["domain"],
        })
    }

    fn check(&self, input: &Map<String, Value>) -> Result<Map<String, Value>, Vec<InputError>> {
        let (typed, map) = read::<Input>(input)?;
        let mut errors = Vec::new();
        in_range("max_subdomains", typed.max_subdomains, 0, 50, &mut errors);
        in_range("max_addresses", typed.max_addresses, 0, 40, &mut errors);
        if errors.is_empty() { Ok(map) } else { Err(errors) }
    }

    fn plan(&self, step: &str, seen: &Seen<'_>) -> Plan {
        let Some(input) = seen.input_as::<Input>() else {
            return Plan::Skip("the recipe's input can't be read".to_owned());
        };
        match step {
            "domain" => {
                let about = json!({"domain": input.domain});
                let mut wants: Vec<Want> =
                    [DNS, RDAP, CERTIFICATES].map(|tool| Want::fields(tool, about.clone())).into();
                wants.push(Want::pivot(PASSIVE_DNS, "HdDomain", &input.domain));
                Plan::Run { wants, note: None }
            }
            "subdomains" => {
                // The domain itself was asked for in the first step, under the name the operator typed.
                let root = input.domain.trim().trim_end_matches('.').to_lowercase();
                let found = unique(
                    seen.of_kind("CtSubdomain")
                        .filter_map(|r| r["name"].as_str())
                        .filter(|name| *name != root)
                        .map(str::to_owned),
                );
                if found.is_empty() {
                    return Plan::Skip("no certificate names a subdomain".to_owned());
                }
                let (names, note) = first(found, input.max_subdomains, "subdomains");
                if names.is_empty() {
                    return Plan::Skip("subdomain lookups are set to 0".to_owned());
                }
                let wants = names
                    .iter()
                    .map(|name| Want::fields(DNS, json!({"domain": name, "rrtypes": SUBDOMAIN_TYPES})))
                    .collect();
                Plan::Run { wants, note }
            }
            "addresses" => {
                let found = unique(
                    seen.of_kind("DnsRecord")
                        .filter(|r| matches!(r["rrtype"].as_str(), Some("A" | "AAAA")))
                        .filter_map(|r| r["value"].as_str())
                        .map(str::to_owned),
                );
                if found.is_empty() {
                    return Plan::Skip("no address was found".to_owned());
                }
                let (ips, note) = first(found, input.max_addresses, "addresses");
                if ips.is_empty() {
                    return Plan::Skip("address lookups are set to 0".to_owned());
                }
                let wants = ips.iter().map(|ip| Want::pivot(ADDRESSES, "HdIpAddress", ip)).collect();
                Plan::Run { wants, note }
            }
            other => Plan::Skip(format!("there is no step {other}")),
        }
    }
}

/// The first `max` of what was found, and a note when that isn't all.
fn first(mut found: Vec<String>, max: u32, what: &str) -> (Vec<String>, Option<String>) {
    let (all, max) = (found.len(), usize::try_from(max).unwrap_or(usize::MAX));
    found.truncate(max);
    let note = (all > max).then(|| format!("{max} of {all} {what} looked up"));
    (found, note)
}
