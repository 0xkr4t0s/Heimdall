//! Companies House answers (its public data API), read without I/O.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::input::uk_number;
use crate::record::{
    Address, CompanyCandidate, CompanyRecord, Kind, Officer, Owner, Party, Source, clean, day, list,
    one_line, query_for, text,
};

pub const SITE: &str = "https://find-and-update.company-information.service.gov.uk";
/// The most the API gives per page.
pub const PAGE: usize = 100;

/// `ownership-of-shares-25-to-50-percent` as words.
fn words(slug: &str) -> String {
    slug.replace(['-', '_'], " ")
}

pub fn address(raw: &Value) -> Option<Address> {
    let part = |key| text(raw, key);
    // A house number belongs to its street: "1 St James's Square".
    let street = match (part("premises"), part("address_line_1")) {
        (Some(premises), Some(line))
            if premises.chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()) =>
        {
            Some(format!("{premises} {line}"))
        }
        (premises, line) => clean(&one_line([premises, line])),
    };
    let street = clean(&one_line([street, part("address_line_2")]));
    let address = Address {
        full: one_line([
            part("care_of").map(|name| format!("c/o {name}")),
            part("po_box").map(|number| format!("PO Box {number}")),
            street.clone(),
            part("locality"),
            part("region"),
            part("postal_code"),
            part("country"),
        ]),
        street,
        city: part("locality"),
        region: part("region"),
        postal_code: part("postal_code"),
        country: part("country").filter(|c| c != "Not specified"),
    };
    (!address.full.is_empty()).then_some(address)
}

pub fn company_url(number: &str) -> String {
    format!("{SITE}/company/{number}")
}

/// The search results of one page.
pub fn search(raw: &Value) -> Vec<CompanyCandidate> {
    list(raw, "items")
        .filter_map(|item| {
            let number = text(item, "company_number")?;
            Some(CompanyCandidate {
                sources: vec![Source::CompaniesHouse],
                name: text(item, "title")?,
                jurisdiction: Some("gb".to_owned()),
                lei: None,
                status: text(item, "company_status").map(|s| words(&s)),
                address: text(item, "address_snippet"),
                query: query_for(None, Some("gb"), Some(&number)),
                number: Some(number),
                evidence_sha256: None,
            })
        })
        .collect()
}

pub fn profile(raw: &Value) -> Result<CompanyRecord, String> {
    let name = text(raw, "company_name").ok_or("no company_name")?;
    let number = text(raw, "company_number").ok_or("no company_number")?;
    let mut record = CompanyRecord::new(Source::CompaniesHouse, name);
    record.url = Some(company_url(&number));
    record.record = format!("company:gb/{number}");
    record.jurisdiction = Some("gb".to_owned());
    record.status = text(raw, "company_status").map(|status| match text(raw, "company_status_detail") {
        Some(detail) => format!("{} ({})", words(&status), words(&detail)),
        None => words(&status),
    });
    record.legal_form = text(raw, "type").map(|kind| words(&kind));
    record.incorporated = day(raw, "date_of_creation");
    record.dissolved = day(raw, "date_of_cessation");
    record.address = raw.get("registered_office_address").and_then(address);
    record.headquarters =
        raw.get("service_address").and_then(address).filter(|a| record.address.as_ref() != Some(a));
    record.previous_names = list(raw, "previous_company_names").filter_map(|n| text(n, "name")).collect();
    record.activities =
        list(raw, "sic_codes").filter_map(Value::as_str).map(|code| format!("SIC {code}")).collect();
    let on = |key: &str| raw.get(key).and_then(Value::as_bool) == Some(true);
    if on("registered_office_is_in_dispute") {
        record.notes.push("The registered office address is in dispute".to_owned());
    }
    if on("undeliverable_registered_office_address") {
        record.notes.push("Post to the registered office is returned".to_owned());
    }
    if on("has_insolvency_history") {
        record.notes.push("The company has an insolvency history".to_owned());
    }
    // An overseas company with a UK branch: where it is really registered.
    if let Some(foreign) = raw.get("foreign_company_details") {
        let registry = foreign.get("originating_registry").unwrap_or(&Value::Null);
        let place = one_line([text(registry, "name"), text(registry, "country")]);
        if let Some(number) = text(foreign, "registration_number") {
            let place = if place.is_empty() { "abroad".to_owned() } else { format!("at {place}") };
            record.notes.push(format!("Registered {place} as {number}"));
        }
    }
    if let Some(parent) = raw.get("branch_company_details").and_then(|b| text(b, "parent_company_name")) {
        record.notes.push(format!("A UK establishment of {parent}"));
    }
    record.number = Some(number);
    Ok(record)
}

/// `SMITH, John Paul, Dr` as `John Paul SMITH` and the title.
fn person_name(name: &str) -> (String, Option<String>) {
    let mut parts = name.split(", ").filter_map(clean);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(surname), Some(forenames), title) => (format!("{forenames} {surname}"), title),
        _ => (clean(name).unwrap_or_default(), None),
    }
}

fn born(raw: &Value) -> Option<String> {
    let date = raw.get("date_of_birth")?;
    let (year, month) = (date.get("year")?.as_u64()?, date.get("month")?.as_u64()?);
    ((1800..=2200).contains(&year) && (1..=12).contains(&month)).then(|| format!("{year:04}-{month:02}"))
}

/// Where a corporate officer or owner says it is registered. People type these fields by hand, so only
/// a number of the UK register's own shape is taken as one there.
fn registration(party: &mut Party, raw: &Value) {
    static UK: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(
            r"(?i)\b(companies house|england|wales|scotland|northern ireland|united kingdom|great britain|uk|gb)\b",
        )
        .unwrap()
    });
    let place = [text(raw, "country_registered"), text(raw, "place_registered")];
    let number = text(raw, "registration_number");
    let in_uk = text(raw, "identification_type").as_deref() == Some("uk-limited-company")
        || place.iter().flatten().any(|p| UK.is_match(p));
    party.legal_form = text(raw, "legal_form");
    match number.as_deref().and_then(uk_number).filter(|_| in_uk) {
        Some(found) => {
            party.jurisdiction = Some("gb".to_owned());
            party.url = Some(company_url(&found));
            party.number = Some(found);
        }
        None => {
            party.number = number;
            let country = heimdall_ftm::PropertyType::Country;
            party.jurisdiction = place.iter().flatten().find_map(|p| country.clean(p)).filter(|c| c != "gb");
        }
    }
}

/// The path after `/`, as the record's id.
fn link(raw: &Value, pointer: &str) -> Option<String> {
    raw.pointer(pointer).and_then(Value::as_str).map(|path| path.trim_matches('/').to_owned())
}

/// A page of officers, and how many there are in all.
pub fn officers(raw: &Value, company: &str) -> (Vec<Officer>, usize) {
    let found = list(raw, "items")
        .enumerate()
        .filter_map(|(at, item)| {
            let name = text(item, "name")?;
            let role = text(item, "officer_role").unwrap_or_else(|| "officer".to_owned());
            let corporate = role.starts_with("corporate-") || item.get("identification").is_some();
            let appointment =
                link(item, "/links/self").unwrap_or_else(|| format!("company/{company}/officer {at} {name}"));
            // `/officers/<id>/appointments`; the id stays the same over one person's appointments,
            // though a person can have several.
            let officer = link(item, "/links/officer/appointments");
            let mut party = Party {
                kind: if corporate { Kind::Company } else { Kind::Person },
                birth: born(item),
                nationality: text(item, "nationality"),
                country_of_residence: text(item, "country_of_residence"),
                occupation: text(item, "occupation").filter(|o| !o.eq_ignore_ascii_case("none")),
                address: item.get("address").and_then(address),
                url: officer.as_ref().map(|path| format!("{SITE}/{path}")),
                record: officer.clone().unwrap_or_else(|| appointment.clone()),
                ..Party::default()
            };
            if corporate {
                party.name = name;
                registration(&mut party, item.get("identification").unwrap_or(&Value::Null));
            } else {
                (party.name, party.title) = person_name(&name);
            }
            Some(Officer {
                party,
                role: words(&role),
                from: day(item, "appointed_on"),
                to: day(item, "resigned_on"),
                record: appointment,
                evidence_sha256: None,
            })
        })
        .collect();
    (found, total(raw))
}

fn total(raw: &Value) -> usize {
    raw.get("total_results").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

/// The band of shares held, from the natures of control.
fn percentage(natures: &[String]) -> Option<String> {
    static BAND: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new("^ownership-of-shares-(?:([0-9]+)-to-([0-9]+)|more-than-([0-9]+))-percent").unwrap()
    });
    natures.iter().find_map(|nature| {
        let band = BAND.captures(nature)?;
        Some(match (band.get(1), band.get(2), band.get(3)) {
            (Some(low), Some(high), _) => format!("{}-{}", low.as_str(), high.as_str()),
            (_, _, Some(low)) => format!(">{}", low.as_str()),
            _ => return None,
        })
    })
}

/// A page of people with significant control and beneficial owners: the owners, notes on those the
/// register doesn't name, and how many there are in all.
pub fn owners(raw: &Value, company: &str) -> (Vec<Owner>, Vec<String>, usize) {
    let (mut found, mut notes) = (Vec::new(), Vec::new());
    for (at, item) in list(raw, "items").enumerate() {
        let kind = text(item, "kind").unwrap_or_default();
        if kind.starts_with("super-secure") {
            notes.push("One owner's details are protected and not shown by the register".to_owned());
            continue;
        }
        let elements = item.get("name_elements").unwrap_or(&Value::Null);
        let by_parts = ["forename", "middle_name", "surname"]
            .iter()
            .filter_map(|k| text(elements, k))
            .collect::<Vec<_>>();
        let Some(name) =
            text(item, "name").filter(|_| by_parts.len() < 2).or_else(|| clean(&by_parts.join(" ")))
        else {
            continue;
        };
        let record =
            link(item, "/links/self").unwrap_or_else(|| format!("company/{company}/owner {at} {name}"));
        let mut party = Party {
            name,
            title: text(elements, "title"),
            kind: if kind.starts_with("individual") {
                Kind::Person
            } else if kind.starts_with("corporate") {
                Kind::Company
            } else {
                Kind::Organisation
            },
            birth: born(item),
            nationality: text(item, "nationality"),
            country_of_residence: text(item, "country_of_residence"),
            address: item.get("address").and_then(address),
            record: record.clone(),
            ..Party::default()
        };
        if let Some(identification) = item.get("identification") {
            registration(&mut party, identification);
        }
        let natures: Vec<String> =
            list(item, "natures_of_control").filter_map(Value::as_str).map(str::to_owned).collect();
        found.push(Owner {
            party,
            percentage: percentage(&natures),
            control: natures.iter().map(|nature| words(nature)).collect(),
            ownership_type: None,
            from: day(item, "notified_on"),
            to: day(item, "ceased_on"),
            record,
            evidence_sha256: None,
        });
    }
    (found, notes, total(raw))
}

/// What the company filed instead of an owner, e.g. "no individual or entity with signficant control"
/// (the register's spelling). Only statements still in force.
pub fn statements(raw: &Value) -> Vec<String> {
    list(raw, "items")
        .filter(|item| day(item, "ceased_on").is_none())
        .filter_map(|item| {
            let since = day(item, "notified_on").map(|d| format!(" (since {d})")).unwrap_or_default();
            Some(format!("Filed about its owners: {}{since}", words(&text(item, "statement")?)))
        })
        .collect()
}

/// Gives an owner who is also an officer of the company the officer's record, so one person is one
/// entity. The register keeps the two lists apart: the same surname, first forename and month of
/// birth within one company is taken as the same person.
pub fn join_owners_to_officers(record: &mut CompanyRecord) {
    let key = |party: &Party| {
        let name = party.name.to_lowercase();
        let mut words = name.split_whitespace();
        let first = words.next()?.to_owned();
        Some((first, words.next_back()?.to_owned(), party.birth.clone()?))
    };
    for owner in record.owners.iter_mut().filter(|o| o.party.kind == Kind::Person) {
        let Some(wanted) = key(&owner.party) else { continue };
        let officer = record
            .officers
            .iter()
            .find(|o| o.party.kind == Kind::Person && key(&o.party).as_ref() == Some(&wanted));
        if let Some(officer) = officer {
            owner.party.record = officer.party.record.clone();
            owner.party.url = officer.party.url.clone();
        }
    }
}
