//! The records as graph entities (03 §5): `Company`, `Person` and `LegalEntity`, their `Address`es, and
//! `Directorship` and `Ownership` between them. Every statement cites the captured answer it was read
//! from. Things a register numbers itself (an officer, an appointment) carry that number as their
//! record, so a second run finds them again; two registers' records of one company meet in the graph,
//! by LEI or register number.

use std::collections::HashMap;

use heimdall_adapter_sdk::{AdapterError, EmitOptions, RunContext};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::{Props, normalize};

use crate::record::{Address, CompanyRecord, Kind, Party, clean, numbers_are_national};

/// The number as the graph can key it: OpenCorporates writes some with `_` in them.
fn plain_number(number: &str) -> Option<String> {
    let kept = |c: char| c.is_alphanumeric() || matches!(c, '.' | '/' | '-');
    let number: String = number.chars().map(|c| if kept(c) { c } else { ' ' }).collect();
    clean(&number).filter(|n| n.chars().any(char::is_alphanumeric))
}

/// The jurisdiction and number. A national number is written plainly (`552 100 554` as `552100554`),
/// so that two registers' spellings of it meet. Where a number is only unique within a court or state
/// it is an `idNumber`: as a `registrationNumber` it would make two companies one (03 §3).
fn set_registration(props: &mut Props, jurisdiction: Option<&str>, number: Option<&str>) {
    let number = number.and_then(plain_number);
    props.set("jurisdiction", jurisdiction.map(str::to_owned));
    if jurisdiction.is_some_and(numbers_are_national) {
        let plain = number.map(|n| normalize::registration_number(&n).unwrap_or(n));
        props.set("registrationNumber", plain);
    } else {
        props.set("idNumber", number);
    }
}

/// One address is one entity however its lines are split or its country is named.
fn address_record(address: &Address) -> String {
    let fold = |text: &str| -> String {
        text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    match (&address.street, &address.postal_code) {
        (Some(street), Some(code)) => format!("address:{}/{}", fold(street), fold(code)),
        _ => format!("address:{}", fold(&address.full)),
    }
}

pub struct Writer<'a> {
    ctx: &'a dyn RunContext,
    evidence: &'a HashMap<String, EvidenceRef>,
    /// What was written already, by everything that makes an emit: officers of one company mostly
    /// share its address.
    written: HashMap<String, String>,
}

impl<'a> Writer<'a> {
    pub fn new(ctx: &'a dyn RunContext, evidence: &'a HashMap<String, EvidenceRef>) -> Self {
        Self { ctx, evidence, written: HashMap::new() }
    }

    async fn emit(
        &mut self,
        schema: &str,
        props: &Props,
        record: &str,
        evidence: Option<&String>,
    ) -> Result<String, AdapterError> {
        let key = format!("{schema} {record} {evidence:?} {props:?}");
        if let Some(id) = self.written.get(&key) {
            return Ok(id.clone());
        }
        let options = EmitOptions {
            evidence: evidence.and_then(|sha| self.evidence.get(sha)).cloned(),
            skip_invalid: true, // e.g. a nationality that isn't a country's name; the result keeps it
            record: Some(record.to_owned()),
            ..EmitOptions::default()
        };
        let id = self.ctx.emit_entity(schema, props, options).await?.id;
        self.written.insert(key, id.clone());
        Ok(id)
    }

    /// Sets `address` and `addressEntity`.
    async fn locate(
        &mut self,
        props: &mut Props,
        addresses: &[&Address],
        evidence: Option<&String>,
    ) -> Result<(), AdapterError> {
        let mut ids = Vec::new();
        for address in addresses {
            let mut own = Props::new();
            own.set("full", [address.full.clone()])
                .set("street", address.street.clone())
                .set("city", address.city.clone())
                .set("region", address.region.clone())
                .set("postalCode", address.postal_code.clone())
                .set("country", address.country.clone());
            ids.push(self.emit("Address", &own, &address_record(address), evidence).await?);
        }
        props.set("address", addresses.iter().map(|a| a.full.clone()));
        props.set("addressEntity", ids);
        Ok(())
    }

    async fn party(&mut self, party: &Party, evidence: Option<&String>) -> Result<String, AdapterError> {
        let mut props = Props::new();
        props.set("name", [party.name.clone()]).set("sourceUrl", party.url.clone());
        self.locate(&mut props, &party.address.iter().collect::<Vec<_>>(), evidence).await?;
        if party.kind == Kind::Person {
            props
                .set("title", party.title.clone())
                .set("birthDate", party.birth.clone())
                .set("nationality", party.nationality.clone())
                .set("country", party.country_of_residence.clone())
                .set("position", party.occupation.clone());
            return self.emit("Person", &props, &party.record, evidence).await;
        }
        props
            .set("leiCode", party.lei.clone())
            .set("legalForm", party.legal_form.clone())
            .set("status", party.status.clone());
        set_registration(&mut props, party.jurisdiction.as_deref(), party.number.as_deref());
        let schema = if party.kind == Kind::Company { "Company" } else { "LegalEntity" };
        self.emit(schema, &props, &party.record, evidence).await
    }

    async fn own(
        &mut self,
        (owner, asset): (String, String),
        props: &mut Props,
        record: &str,
        evidence: Option<&String>,
    ) -> Result<(), AdapterError> {
        if owner == asset {
            return Ok(()); // two names for one company, which the graph has merged
        }
        props.set("owner", [owner]).set("asset", [asset]);
        self.emit("Ownership", props, record, evidence).await?;
        Ok(())
    }

    /// Writes one register's record of a company and everyone in it.
    pub async fn company(
        &mut self,
        record: &CompanyRecord,
        include_former: bool,
    ) -> Result<(), AdapterError> {
        let evidence = record.evidence_sha256.as_ref();
        let mut props = Props::new();
        props
            .set("name", [record.name.clone()])
            .set("leiCode", record.lei.clone())
            .set("status", record.status.clone())
            .set("legalForm", record.legal_form.clone())
            .set("incorporationDate", record.incorporated.clone())
            .set("dissolutionDate", record.dissolved.clone())
            .set("previousName", record.previous_names.clone())
            .set("alias", record.other_names.clone())
            .set("sector", record.activities.clone())
            .set("swiftBic", record.bic.clone());
        let page = if record.source == crate::record::Source::OpenCorporates {
            "opencorporatesUrl"
        } else {
            "sourceUrl"
        };
        props.set(page, record.url.clone());
        set_registration(&mut props, record.jurisdiction.as_deref(), record.number.as_deref());
        let addresses: Vec<&Address> = record.address.iter().chain(&record.headquarters).collect();
        self.locate(&mut props, &addresses, evidence).await?;
        let company = self.emit("Company", &props, &record.record, evidence).await?;

        for officer in record.officers.iter().filter(|o| include_former || o.to.is_none()) {
            let evidence = officer.evidence_sha256.as_ref();
            let director = self.party(&officer.party, evidence).await?;
            let mut props = Props::new();
            props
                .set("director", [director])
                .set("organization", [company.clone()])
                .set("role", [officer.role.clone()])
                .set("startDate", officer.from.clone())
                .set("endDate", officer.to.clone());
            self.emit("Directorship", &props, &officer.record, evidence).await?;
        }
        for owner in record.owners.iter().filter(|o| include_former || o.to.is_none()) {
            let evidence = owner.evidence_sha256.as_ref();
            let party = self.party(&owner.party, evidence).await?;
            let mut props = Props::new();
            props
                .set("role", owner.control.clone())
                .set("percentage", owner.percentage.clone())
                .set("ownershipType", owner.ownership_type.clone())
                .set("startDate", owner.from.clone())
                .set("endDate", owner.to.clone());
            self.own((party, company.clone()), &mut props, &owner.record, evidence).await?;
        }
        let evidence = record.subsidiaries_evidence_sha256.as_ref();
        for subsidiary in &record.subsidiaries {
            let asset = self.party(subsidiary, evidence).await?;
            // The record a lookup of the subsidiary itself gives its direct parent: one link, not two.
            let link = match (&subsidiary.lei, &record.lei) {
                (Some(child), Some(parent)) => format!("parent:{child}/direct/{parent}"),
                _ => format!("{}/{}", record.record, subsidiary.record),
            };
            let mut props = Props::new();
            props.set("role", ["direct parent, consolidates its accounts"]).set("ownershipType", ["direct"]);
            self.own((company.clone(), asset), &mut props, &link, evidence).await?;
        }
        Ok(())
    }
}
