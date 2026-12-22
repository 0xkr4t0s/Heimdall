//! GLEIF answers (JSON:API), read without I/O.

use heimdall_ftm::normalize::lei as valid_lei;
use serde_json::Value;

use crate::input::jurisdiction;
use crate::record::{
    Address, CompanyCandidate, CompanyRecord, Owner, Party, Source, clean, day, list, one_line, query_for,
    text,
};

/// GLEIF's codes for the register at Companies House: England and Wales, Northern Ireland, Scotland.
const COMPANIES_HOUSE: [&str; 3] = ["RA000585", "RA000586", "RA000587"];

/// The most the API gives per page.
pub const PAGE: usize = 200;

fn address(raw: &Value) -> Option<Address> {
    let street = clean(&one_line(list(raw, "addressLines").map(|l| l.as_str().and_then(clean))));
    let part = |key| text(raw, key);
    let address = Address {
        full: one_line([street.clone(), part("city"), part("region"), part("postalCode"), part("country")]),
        street,
        city: part("city"),
        region: part("region"),
        postal_code: part("postalCode"),
        country: part("country"),
    };
    (!address.full.is_empty()).then_some(address)
}

/// `ACTIVE` as `active`, with the LEI's own status when it isn't current.
fn status(attributes: &Value) -> Option<String> {
    let entity = attributes.pointer("/entity/status").and_then(Value::as_str)?.to_lowercase();
    Some(match attributes.pointer("/registration/status").and_then(Value::as_str) {
        None | Some("ISSUED") => entity,
        Some(lei) => format!("{entity} (LEI {})", lei.to_lowercase().replace('_', " ")),
    })
}

/// One LEI record: `data` of an answer about one company, or an item of a list.
pub fn record(data: &Value) -> Result<CompanyRecord, String> {
    let attributes = data.get("attributes").ok_or("no attributes")?;
    let entity = attributes.get("entity").ok_or("no entity")?;
    let lei = text(attributes, "lei").and_then(|l| valid_lei(&l).ok()).ok_or("no LEI")?;
    let name = entity.get("legalName").and_then(|n| text(n, "name")).ok_or("no legalName")?;
    let mut record = CompanyRecord::new(Source::Gleif, name);
    let number = text(entity, "registeredAs");
    let register = entity.pointer("/registeredAt/id").and_then(Value::as_str).unwrap_or_default();
    record.jurisdiction = if COMPANIES_HOUSE.contains(&register) {
        Some("gb".to_owned())
    } else {
        text(entity, "jurisdiction").and_then(|j| jurisdiction(&j))
    };
    record.number = match (number, record.jurisdiction.as_deref()) {
        (Some(number), Some("gb")) => Some(crate::input::uk_number(&number).unwrap_or(number)),
        (number, _) => number,
    };
    record.status = status(attributes);
    record.legal_form = entity.get("legalForm").and_then(|form| {
        text(form, "other").or_else(|| text(form, "id").map(|code| format!("ELF code {code}")))
    });
    record.incorporated = day(entity, "creationDate");
    record.dissolved = entity.get("expiration").and_then(|e| day(e, "date"));
    record.address = entity.get("legalAddress").and_then(address);
    record.headquarters =
        entity.get("headquartersAddress").and_then(address).filter(|a| record.address.as_ref() != Some(a));
    for other in list(entity, "otherNames").chain(list(entity, "transliteratedOtherNames")) {
        let Some(name) = text(other, "name") else { continue };
        let previous = text(other, "type").is_some_and(|kind| kind.starts_with("PREVIOUS"));
        let names = if previous { &mut record.previous_names } else { &mut record.other_names };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    record.bic = list(attributes, "bic").filter_map(|b| clean(b.as_str()?)).collect();
    if let Some(successor) = entity.get("successorEntity").and_then(|s| text(s, "name")) {
        record.notes.push(format!("Succeeded by {successor}"));
    }
    record.url = Some(format!("https://search.gleif.org/#/record/{lei}"));
    record.record = format!("lei:{lei}");
    record.lei = Some(lei);
    Ok(record)
}

/// The records of a list, and how many GLEIF counts. An item that can't be read is left out.
pub fn records(raw: &Value) -> Result<(Vec<CompanyRecord>, Option<i64>), String> {
    let items = raw.get("data").and_then(Value::as_array).ok_or("no data list")?;
    let total = raw.pointer("/meta/pagination/total").and_then(Value::as_i64);
    Ok((items.iter().filter_map(|item| record(item).ok()).collect(), total))
}

pub fn candidate(record: &CompanyRecord) -> CompanyCandidate {
    CompanyCandidate {
        sources: vec![record.source],
        name: record.name.clone(),
        jurisdiction: record.jurisdiction.clone(),
        number: record.number.clone(),
        lei: record.lei.clone(),
        status: record.status.clone(),
        address: record.address.as_ref().map(|a| a.full.clone()),
        query: query_for(record.lei.as_deref(), record.jurisdiction.as_deref(), record.number.as_deref()),
        evidence_sha256: record.evidence_sha256.clone(),
    }
}

/// The company of a record as a party of another's.
pub fn party(record: &CompanyRecord) -> Party {
    Party {
        name: record.name.clone(),
        jurisdiction: record.jurisdiction.clone(),
        number: record.number.clone(),
        lei: record.lei.clone(),
        legal_form: record.legal_form.clone(),
        status: record.status.clone(),
        address: record.address.clone(),
        url: record.url.clone(),
        record: record.record.clone(),
        ..Party::default()
    }
}

/// Which of the two parents a company reports: the one that directly, and the one that ultimately,
/// consolidates its accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parent {
    Direct,
    Ultimate,
}

impl Parent {
    pub fn word(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Ultimate => "ultimate",
        }
    }
}

/// What a record says there is to ask about a parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reported {
    Relationship,
    Exception,
    Nothing,
}

pub fn reported(data: &Value, parent: Parent) -> Reported {
    let links = data.pointer(&format!("/relationships/{}-parent/links", parent.word()));
    match links {
        Some(links) if links.get("relationship-record").is_some() => Reported::Relationship,
        Some(links) if links.get("reporting-exception").is_some() => Reported::Exception,
        _ => Reported::Nothing,
    }
}

/// A relationship record: the parent's LEI, and the ownership without its party's details.
pub fn relationship(raw: &Value, child: &str, parent: Parent) -> Result<(String, Owner), String> {
    let relationship = raw.pointer("/data/attributes/relationship").ok_or("no relationship")?;
    let lei = relationship
        .pointer("/endNode/id")
        .and_then(Value::as_str)
        .and_then(|id| valid_lei(id).ok())
        .ok_or("no parent LEI")?;
    let period = list(relationship, "periods")
        .find(|p| text(p, "type").as_deref() == Some("RELATIONSHIP_PERIOD"))
        .unwrap_or(&Value::Null);
    let over = text(relationship, "status").is_some_and(|status| status != "ACTIVE");
    let mut control = vec![format!("{} parent, consolidates its accounts", parent.word())];
    if over {
        control.push("no longer in force".to_owned());
    }
    let owner = Owner {
        control,
        ownership_type: Some(parent.word().to_owned()),
        from: day(period, "startDate"),
        to: day(period, "endDate"),
        record: format!("parent:{child}/{}/{lei}", parent.word()),
        ..Owner::default()
    };
    Ok((lei, owner))
}

/// Why the company names no parent, in words.
pub fn exception(raw: &Value, parent: Parent) -> Option<String> {
    let reason = text(raw.pointer("/data/attributes")?, "reason")?;
    let why = match reason.as_str() {
        "NATURAL_PERSONS" => "people control it, and no company consolidates its accounts",
        "NON_CONSOLIDATING" => "the company that controls it doesn't have to consolidate accounts",
        "NO_KNOWN_PERSON" => "no one is known to control it, e.g. because its shares are widely held",
        "NO_LEI" => "its parent has no LEI and did not agree to be named",
        "BINDING_LEGAL_COMMITMENTS" | "LEGAL_OBSTACLES" => "it says the law keeps it from naming the parent",
        "CONSENT_NOT_OBTAINED" => "its parent did not consent",
        "DETRIMENT_NOT_EXCLUDED" | "DISCLOSURE_DETRIMENTAL" => "it says naming the parent could do harm",
        _ => return Some(format!("No {} parent reported ({reason})", parent.word())),
    };
    Some(format!("No {} parent reported: {why} ({reason})", parent.word()))
}
