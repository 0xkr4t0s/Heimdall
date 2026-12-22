//! Pure parsing for `ti_dns` (04 §3 rule 2): DNS questions and answers in wire format (RFC 1035),
//! as DNS-over-HTTPS carries them (RFC 8484). No I/O, so tests run on fixtures. Port of
//! `backend/heimdall/adapters/ti_dns/parse.py`.

use heimdall_ftm::normalize as n;
use serde::{Deserialize, Serialize};

use crate::wire::{self, Name, Rdata};

/// The record types a run may ask for, in the reference's `Literal` order (also the default).
pub const RRTYPES: [&str; 8] = ["A", "AAAA", "CNAME", "MX", "NS", "TXT", "SOA", "CAA"];

/// The wire number of a type in [`RRTYPES`].
pub fn rrtype_number(rrtype: &str) -> u16 {
    match rrtype {
        "A" => 1,
        "AAAA" => 28,
        "CNAME" => 5,
        "MX" => 15,
        "NS" => 2,
        "TXT" => 16,
        "SOA" => 6,
        _ => 257,
    }
}

/// One record of an answer. `name` is its owner, which differs from the queried domain at the
/// end of a CNAME chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsRecord {
    pub name: String,
    pub rrtype: String,
    pub value: String,
    pub ttl: i64,
}

/// All the values one record type has now: what a monitor compares (TI-006). An empty set says there
/// are none; a type that got no answer has no set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DnsRecordSet {
    pub domain: String,
    pub rrtype: String,
    /// Sorted. An SOA record is without its serial, which counts up with every edit of the zone and
    /// on some servers by itself.
    pub values: Vec<String>,
    pub evidence_sha256: String,
}

/// The values of each asked type that was answered. NXDOMAIN answers for every type: nothing is there
/// but, at most, the CNAME that leads to the missing name (RFC 6604).
pub fn record_sets(domain: &str, asked: &[String], answers: &[DnsAnswer]) -> Vec<(String, Vec<String>)> {
    let missing = answers.iter().find(|a| a.rcode == "NXDOMAIN");
    asked
        .iter()
        .filter_map(|rrtype| {
            let own = answers.iter().find(|a| a.rrtype == *rrtype && a.rcode == "NOERROR");
            let answer = own.or(missing)?;
            let mut values: Vec<String> = answer
                .records
                .iter()
                // Of a chain of CNAMEs only the first is the domain's own.
                .filter(|r| r.rrtype == *rrtype && (rrtype != "CNAME" || r.name == domain))
                .map(|r| if rrtype == "SOA" { without_serial(&r.value) } else { r.value.clone() })
                .collect();
            values.sort();
            values.dedup();
            Some((rrtype.clone(), values))
        })
        .collect()
}

fn without_serial(soa: &str) -> String {
    let mut fields: Vec<&str> = soa.split(' ').collect();
    if fields.len() == 7 {
        fields.remove(2);
    }
    fields.join(" ")
}

/// An answer: its rcode (`NOERROR`, `NXDOMAIN`, `SERVFAIL`, ...) and records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsAnswer {
    pub rrtype: String,
    pub rcode: String,
    pub records: Vec<DnsRecord>,
}

/// Why an answer couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    /// The reference's `ParseError`, with its message.
    Parse(String),
    /// The reference lets an exception out instead (`AttributeError`, `NormalizationError`): an
    /// address record of a class other than IN. Named by the Python exception.
    Crash(&'static str),
}

/// The question in wire format, ID 0 as RFC 8484 §4.1 recommends for DoH (it makes answers
/// cacheable, and HTTPS already ties the answer to the request). `domain` is normalised.
pub fn make_query(domain: &str, rrtype: &str) -> Vec<u8> {
    let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
    wire::make_query(&labels, rrtype_number(rrtype))
}

/// `_name`: lower-case, without the final dot; the root is `.`.
fn name_value(name: &Name) -> String {
    if name.is_root() { ".".to_owned() } else { name.to_text(true).to_ascii_lowercase() }
}

/// The record's value as `HdDnsRecord.value` holds it: addresses compressed, host names
/// lower-case without the final dot, TXT strings joined (as SPF and DKIM read them).
fn record_value(rrtype: &str, rdata: &Rdata) -> Result<String, AnswerError> {
    match (rrtype, rdata) {
        ("A" | "AAAA", Rdata::A(_) | Rdata::Aaaa(_)) => {
            n::ip(&rdata.to_text()).map_err(|_| AnswerError::Crash("NormalizationError"))
        }
        ("A" | "AAAA", _) => Err(AnswerError::Crash("AttributeError")),
        ("CNAME" | "NS" | "PTR" | "DNAME", Rdata::Target(target)) => Ok(name_value(target)),
        ("MX", Rdata::Mx(pref, exchange)) => Ok(format!("{pref} {}", name_value(exchange))),
        ("TXT", Rdata::Txt(strings)) => Ok(String::from_utf8_lossy(&strings.concat()).into_owned()),
        ("SOA", Rdata::Soa { mname, rname, ints }) => Ok(format!(
            "{} {} {} {} {} {} {}",
            name_value(mname),
            name_value(rname),
            ints[0],
            ints[1],
            ints[2],
            ints[3],
            ints[4]
        )),
        _ => Ok(rdata.to_text()),
    }
}

/// What [`parse_answer`] returns, with the flag [`wire::Read::unported`] of the two messages.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub answer: Result<DnsAnswer, AnswerError>,
    pub unported: bool,
}

/// The answer section of a response to `query_wire`. A `ParseError` for anything that isn't a
/// DNS message answering that question. DNSSEC signatures are left out.
pub fn parse_answer(query_wire: &[u8], answer_wire: &[u8]) -> Result<DnsAnswer, AnswerError> {
    read_answer(query_wire, answer_wire).answer
}

/// [`parse_answer`], telling also whether dnspython might have read the messages differently.
pub fn read_answer(query_wire: &[u8], answer_wire: &[u8]) -> Parsed {
    let query = wire::from_wire(query_wire);
    let answer = wire::from_wire(answer_wire);
    let unported = query.unported || answer.unported;
    let answer = (|| {
        let query = query.message.map_err(|e| AnswerError::Parse(format!("not a DNS message: {}", e.0)))?;
        let answer = answer.message.map_err(|e| AnswerError::Parse(format!("not a DNS message: {}", e.0)))?;
        if !query.is_response(&answer) {
            return Err(AnswerError::Parse("the DNS answer does not match the question".to_owned()));
        }
        let rrtype = crate::tables::rdtype_text(query.question().first().map_or(0, |q| q.rdtype));
        let mut records = Vec::new();
        for rrset in answer.answer() {
            if rrset.rdtype == 46 {
                continue;
            }
            let rtype = crate::tables::rdtype_text(rrset.rdtype);
            let Ok(owner) = n::domain(&rrset.name.to_text(false)) else {
                continue; // an owner name 03 §3 can't normalise (e.g. the root); nothing to hang it on
            };
            let mut values = Vec::new();
            for rdata in &rrset.rdatas {
                values.push(record_value(&rtype, rdata)?);
            }
            values.sort(); // an RRset has no order
            for value in values {
                records.push(DnsRecord {
                    name: owner.clone(),
                    rrtype: rtype.clone(),
                    value,
                    ttl: i64::from(rrset.ttl),
                });
            }
        }
        Ok(DnsAnswer { rrtype, rcode: crate::tables::rcode_text(answer.rcode()), records })
    })();
    Parsed { answer, unported }
}

/// A parsed message in the zone-file-like text form `dig` shows, for the evidence bundle. None
/// when the message can't be read (the reference only calls it on an answer it parsed).
pub fn message_text(wire_bytes: &[u8]) -> Option<String> {
    wire::from_wire(wire_bytes).message.ok().map(|m| m.to_text())
}
