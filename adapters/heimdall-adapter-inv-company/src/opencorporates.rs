//! OpenCorporates answers (API v0.4), read without I/O.

use serde_json::Value;

use crate::input::jurisdiction;
use crate::names::is_an_organisation;
use crate::record::{
    Address, CompanyCandidate, CompanyRecord, Kind, Officer, Owner, Party, Source, clean, day, list,
    query_for, text,
};

fn address(raw: &Value) -> Option<Address> {
    let parts = raw.get("registered_address").unwrap_or(&Value::Null);
    let full = text(raw, "registered_address_in_full")?;
    Some(Address {
        full,
        street: text(parts, "street_address"),
        city: text(parts, "locality"),
        region: text(parts, "region"),
        postal_code: text(parts, "postal_code"),
        country: text(parts, "country"),
    })
}

fn status(raw: &Value) -> Option<String> {
    text(raw, "current_status").or_else(|| {
        (raw.get("inactive").and_then(Value::as_bool) == Some(true)).then(|| "inactive".to_owned())
    })
}

/// `us_de` as `us-de`.
fn place(raw: &Value) -> Option<String> {
    text(raw, "jurisdiction_code").and_then(|code| jurisdiction(&code))
}

pub fn search(raw: &Value) -> Result<Vec<CompanyCandidate>, String> {
    let companies = raw.pointer("/results/companies").and_then(Value::as_array).ok_or("no companies list")?;
    Ok(companies
        .iter()
        .filter_map(|item| {
            let company = item.get("company")?;
            let (place, number) = (place(company), text(company, "company_number"));
            Some(CompanyCandidate {
                sources: vec![Source::OpenCorporates],
                name: text(company, "name")?,
                lei: None,
                status: status(company),
                address: text(company, "registered_address_in_full"),
                query: query_for(None, place.as_deref(), number.as_deref()),
                jurisdiction: place,
                number,
                evidence_sha256: None,
            })
        })
        .collect())
}

/// Another company a record names.
fn company_party(raw: &Value) -> Option<Party> {
    let (place, number) = (place(raw), text(raw, "company_number"));
    let url = text(raw, "opencorporates_url");
    let name = text(raw, "name")?;
    Some(Party {
        record: match (&place, &number, &url) {
            (Some(place), Some(number), _) => format!("company:{place}/{number}"),
            (_, _, Some(url)) => url.clone(),
            _ => format!("company:{name}"),
        },
        name,
        jurisdiction: place,
        number,
        url,
        ..Party::default()
    })
}

pub fn company(raw: &Value) -> Result<CompanyRecord, String> {
    let company = raw.pointer("/results/company").ok_or("no company")?;
    let name = text(company, "name").ok_or("no name")?;
    let number = text(company, "company_number").ok_or("no company_number")?;
    let place = place(company).ok_or("no jurisdiction_code")?;
    let id = format!("company:{place}/{number}");
    let mut record = CompanyRecord::new(Source::OpenCorporates, name);
    record.status = status(company);
    record.legal_form = text(company, "company_type");
    record.incorporated = day(company, "incorporation_date");
    record.dissolved = day(company, "dissolution_date");
    record.address = address(company);
    record.previous_names = list(company, "previous_names").filter_map(|n| text(n, "company_name")).collect();
    record.other_names = list(company, "alternative_names").filter_map(|n| text(n, "company_name")).collect();
    record.activities = list(company, "industry_codes")
        .filter_map(|item| {
            let code = item.get("industry_code")?;
            clean(
                &[text(code, "code"), text(code, "description")]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
        .collect();
    record.url = text(company, "opencorporates_url");
    record.officers = list(company, "officers")
        .enumerate()
        .filter_map(|(at, item)| {
            let officer = item.get("officer")?;
            let name = text(officer, "name")?;
            let own = match officer.get("id").and_then(Value::as_u64) {
                Some(id) => format!("officer:{id}"),
                None => format!("{id}/officer {at} {name}"),
            };
            Some(Officer {
                party: Party {
                    // The API doesn't say what an officer is; a legal form in the name does.
                    kind: if is_an_organisation(&name) { Kind::Organisation } else { Kind::Person },
                    birth: day(officer, "date_of_birth"),
                    nationality: text(officer, "nationality"),
                    occupation: text(officer, "occupation"),
                    address: text(officer, "address").map(|full| Address { full, ..Address::default() }),
                    url: text(officer, "opencorporates_url"),
                    record: own.clone(),
                    name,
                    ..Party::default()
                },
                role: text(officer, "position").unwrap_or_else(|| "officer".to_owned()),
                from: day(officer, "start_date"),
                to: day(officer, "end_date"),
                record: own,
                evidence_sha256: None,
            })
        })
        .collect();
    for (field, kind) in [("controlling_entity", "direct"), ("ultimate_controlling_company", "ultimate")] {
        let Some(party) = company.get(field).and_then(company_party) else { continue };
        record.owners.push(Owner {
            control: vec![field.replace('_', " ")],
            ownership_type: Some(kind.to_owned()),
            record: format!("{id}/{field}/{}", party.record),
            party,
            ..Owner::default()
        });
    }
    let hidden = list(company, "ultimate_beneficial_owners").count();
    if hidden > 0 {
        record.notes.push(format!("{hidden} beneficial owners are listed in the captured answer"));
    }
    if let Some(home) = company.get("home_company").and_then(company_party) {
        record.notes.push(format!("A branch of {}", home.name));
    }
    for group in list(company, "corporate_groupings") {
        if let Some(name) = group.get("corporate_grouping").and_then(|g| text(g, "name")) {
            record.notes.push(format!("In OpenCorporates' corporate grouping {name}"));
        }
    }
    record.jurisdiction = Some(place);
    record.number = Some(number);
    record.record = id;
    Ok(record)
}
