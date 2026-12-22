//! What the three registers say, in one shape: the run's results, and what `graph` writes.

use heimdall_ftm::normalize;
use serde::Serialize;
use serde_json::Value;

/// The registers, in the order they are asked and listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    CompaniesHouse,
    Gleif,
    #[serde(rename = "opencorporates")]
    OpenCorporates,
}

impl Source {
    pub const ALL: [Self; 3] = [Self::CompaniesHouse, Self::Gleif, Self::OpenCorporates];

    pub fn label(self) -> &'static str {
        match self {
            Self::CompaniesHouse => "Companies House",
            Self::Gleif => "GLEIF",
            Self::OpenCorporates => "OpenCorporates",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Address {
    /// In one line, as the register's parts give it.
    pub full: String,
    pub street: Option<String>,
    pub city: Option<String>,
    pub region: Option<String>,
    pub postal_code: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Person,
    #[default]
    Company,
    /// An organisation of a kind the register doesn't tell.
    Organisation,
}

/// Someone a company's record names: an officer, an owner, a subsidiary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Party {
    pub name: String,
    pub kind: Kind,
    pub title: Option<String>,
    /// `YYYY-MM`, or a full date where the register shows one.
    pub birth: Option<String>,
    pub nationality: Option<String>,
    pub country_of_residence: Option<String>,
    pub occupation: Option<String>,
    pub jurisdiction: Option<String>,
    pub number: Option<String>,
    pub lei: Option<String>,
    pub legal_form: Option<String>,
    pub status: Option<String>,
    pub address: Option<Address>,
    /// The party's page at the register.
    pub url: Option<String>,
    /// The register's own id of the party, which keeps it one entity over repeated runs.
    pub record: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Officer {
    pub party: Party,
    pub role: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub record: String,
    pub evidence_sha256: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Owner {
    pub party: Party,
    /// How it controls the company, in the register's words.
    pub control: Vec<String>,
    /// Share of the shares, `25-50`, where the register gives a band.
    pub percentage: Option<String>,
    /// `direct`, `ultimate` or none.
    pub ownership_type: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub record: String,
    pub evidence_sha256: Option<String>,
}

/// One company as one register has it. A company two registers know gives two results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompanyRecord {
    pub source: Source,
    pub name: String,
    pub jurisdiction: Option<String>,
    pub number: Option<String>,
    pub lei: Option<String>,
    pub status: Option<String>,
    pub legal_form: Option<String>,
    pub incorporated: Option<String>,
    pub dissolved: Option<String>,
    pub address: Option<Address>,
    /// Where it is run from, when that is another address.
    pub headquarters: Option<Address>,
    pub previous_names: Vec<String>,
    pub other_names: Vec<String>,
    /// SIC and other activity codes.
    pub activities: Vec<String>,
    pub bic: Vec<String>,
    pub url: Option<String>,
    pub officers: Vec<Officer>,
    pub owners: Vec<Owner>,
    pub subsidiaries: Vec<Party>,
    /// How many the register counts, when it listed fewer.
    pub subsidiaries_total: Option<i64>,
    pub subsidiaries_evidence_sha256: Option<String>,
    /// What the register says about ownership in words, and what could not be read.
    pub notes: Vec<String>,
    pub record: String,
    /// The captured answer with the company's own data.
    pub evidence_sha256: Option<String>,
}

impl CompanyRecord {
    pub fn new(source: Source, name: String) -> Self {
        Self {
            source,
            name,
            jurisdiction: None,
            number: None,
            lei: None,
            status: None,
            legal_form: None,
            incorporated: None,
            dissolved: None,
            address: None,
            headquarters: None,
            previous_names: Vec::new(),
            other_names: Vec::new(),
            activities: Vec::new(),
            bic: Vec::new(),
            url: None,
            officers: Vec::new(),
            owners: Vec::new(),
            subsidiaries: Vec::new(),
            subsidiaries_total: None,
            subsidiaries_evidence_sha256: None,
            notes: Vec::new(),
            record: String::new(),
            evidence_sha256: None,
        }
    }
}

/// A search result that was not opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompanyCandidate {
    pub sources: Vec<Source>,
    pub name: String,
    pub jurisdiction: Option<String>,
    pub number: Option<String>,
    pub lei: Option<String>,
    pub status: Option<String>,
    pub address: Option<String>,
    /// What to give as the query to look this one up.
    pub query: Option<String>,
    pub evidence_sha256: Option<String>,
}

/// How each register answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceState {
    pub source: Source,
    /// `found`, `nothing`, `not_asked` or `failed`.
    pub status: &'static str,
    pub detail: Option<String>,
}

/// The first result of a run: how the query was read, and what each register did with it. A register
/// that failed or was not asked is named here, so its silence is not read as "no such company".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompanyLookup {
    pub query: String,
    /// `lei`, `number` or `name`.
    pub read_as: &'static str,
    pub sources: Vec<SourceState>,
    pub companies: usize,
    pub candidates: usize,
}

// ---------- reading answers ----------

/// A text field that is there and not empty, its spaces collapsed.
pub fn text(object: &Value, key: &str) -> Option<String> {
    clean(object.get(key)?.as_str()?)
}

pub fn clean(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// The day of a date or timestamp; anything else is left out.
pub fn day(object: &Value, key: &str) -> Option<String> {
    let value = object.get(key)?.as_str()?.trim();
    let day = value.get(..10)?;
    let shaped =
        day.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    shaped.then(|| day.to_owned())
}

/// The objects in the list under `key`; none when there is no list.
pub fn list<'a>(object: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    object.get(key).and_then(Value::as_array).into_iter().flatten()
}

/// Parts of an address, those given twice in a row or empty left out.
pub fn one_line(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in parts.into_iter().flatten() {
        if out.last() != Some(&part) {
            out.push(part);
        }
    }
    out.join(", ")
}

/// Whether numbers in this register are given out once for the whole country, so that (jurisdiction,
/// number) names one company (03 §3). German numbers repeat between courts, and American, Canadian and
/// Emirati ones between states.
pub fn numbers_are_national(jurisdiction: &str) -> bool {
    !matches!(jurisdiction, "de" | "us" | "ca" | "ae") && !jurisdiction.contains('-')
}

/// The query that finds this company again.
pub fn query_for(lei: Option<&str>, jurisdiction: Option<&str>, number: Option<&str>) -> Option<String> {
    match (lei, jurisdiction, number) {
        (Some(lei), _, _) => Some(format!("lei:{lei}")),
        (None, Some(jurisdiction), Some(number)) => Some(format!("{jurisdiction}:{number}")),
        _ => None,
    }
}

/// Whether two register numbers are the same but for how they are written.
pub fn same_number(a: &str, b: &str) -> bool {
    let plain = |n: &str| normalize::registration_number(n).unwrap_or_else(|_| n.to_uppercase());
    let (a, b) = (plain(a), plain(b));
    a == b || (!a.is_empty() && a.trim_start_matches('0') == b.trim_start_matches('0'))
}
