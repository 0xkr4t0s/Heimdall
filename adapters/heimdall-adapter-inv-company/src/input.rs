//! What a run looks up: an LEI, a number in a country's company register, or a name.

use std::sync::LazyLock;

use heimdall_adapter_sdk::pystr::{collapse_space, len, strip};
use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_ftm::normalize;
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

pub const MAX_QUERY_CHARS: usize = 200;
pub const MAX_COMPANIES: i64 = 10;
pub const MAX_RESULTS: i64 = 50;
pub const MAX_SUBSIDIARIES: i64 = 200;

/// How the query was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Lei(String),
    /// A register number, with the register's jurisdiction as OpenCorporates and GLEIF divide them
    /// (`gb`, `us-de`).
    Number {
        jurisdiction: String,
        number: String,
    },
    Name(String),
}

impl Lookup {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Lei(_) => "lei",
            Self::Number { .. } => "number",
            Self::Name(_) => "name",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompanyInput {
    /// As given, spaces collapsed.
    pub query: String,
    pub jurisdiction: Option<String>,
    /// Companies of exactly the searched name that are opened.
    pub max_companies: i64,
    /// Search results read from each source.
    pub max_results: i64,
    pub max_subsidiaries: i64,
    /// Whether resigned officers and former owners go into the graph; the result always lists them.
    pub include_former: bool,
    #[serde(skip)]
    pub lookup: Lookup,
}

#[allow(clippy::unwrap_used)] // constant patterns
static UK_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^([0-9]{8}|[A-Z]{2}[0-9]{6}|R[0-9]{7}|(IP|SP)[0-9]{5}[A-Z])$").unwrap());
#[allow(clippy::unwrap_used)]
static PREFIXED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^([A-Za-z]{2}(?:[-_][A-Za-z0-9]{1,3})?) ?: ?(.*[0-9].*)$").unwrap());

/// A Companies House number as the register writes it: 8 characters, `445790` padded to `00445790`.
pub fn uk_number(text: &str) -> Option<String> {
    let mut number: String =
        text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    if (6..8).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()) {
        number = format!("{number:0>8}");
    }
    UK_NUMBER.is_match(&number).then_some(number)
}

/// `gb` for the United Kingdom's parts, which share one register; otherwise 03 §3's form.
pub fn jurisdiction(text: &str) -> Option<String> {
    let code = normalize::jurisdiction(text).ok()?;
    let country = code.split('-').next().unwrap_or_default();
    // FtM's list says which two letters are a country (it also reads names and old codes, which give
    // another code); `uk` is one people write.
    match country {
        "gb" | "uk" => Some("gb".to_owned()),
        _ => {
            heimdall_ftm::PropertyType::Country.clean(country).filter(|known| known == country).map(|_| code)
        }
    }
}

/// `HRB 1234 B` with a jurisdiction next to it; `3M` and `Studio 2000` are names.
fn looks_like_a_number(text: &str) -> bool {
    let digits = text.chars().filter(char::is_ascii_digit).count();
    digits >= 4 && text.chars().filter(|c| c.is_alphabetic()).count() <= 4
}

fn read(query: &str, given: Option<&str>) -> Result<Lookup, String> {
    let lower = query.to_lowercase();
    if let Some(code) = lower.strip_prefix("lei:") {
        return normalize::lei(code).map(Lookup::Lei).map_err(|e| e.to_string());
    }
    if let Ok(code) = normalize::lei(query) {
        return Ok(Lookup::Lei(code));
    }
    let number = |jurisdiction: String, number: &str| {
        if jurisdiction != "gb" {
            return Ok(Lookup::Number { jurisdiction, number: strip(number).to_owned() });
        }
        uk_number(number)
            .map(|number| Lookup::Number { jurisdiction, number })
            .ok_or_else(|| format!("{number} is not a Companies House number"))
    };
    if let Some(found) = PREFIXED.captures(query)
        && let Some(code) = jurisdiction(&found[1])
    {
        return number(code, &found[2]);
    }
    match given {
        None | Some("gb") => {
            if let Some(found) = uk_number(query) {
                return Ok(Lookup::Number { jurisdiction: "gb".to_owned(), number: found });
            }
        }
        Some(code) if looks_like_a_number(query) => return number(code.to_owned(), query),
        Some(_) => {}
    }
    if query.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return Err("give a company's name, register number or LEI".to_owned());
    }
    Ok(Lookup::Name(query.to_owned()))
}

fn int(
    object: &Map<String, Value>,
    field: &str,
    (min, max, default): (i64, i64, i64),
    errors: &mut Vec<InputError>,
) -> i64 {
    match object.get(field).filter(|v| !v.is_null()).map(lax::int) {
        None => default,
        Some(Ok(n)) if (min..=max).contains(&n) => n,
        Some(Ok(_)) => {
            errors.push(InputError::at(field, format!("Input should be between {min} and {max}")));
            default
        }
        Some(Err(message)) => {
            errors.push(InputError::at(field, message));
            default
        }
    }
}

impl AdapterInput for CompanyInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of CompanyInput",
            )]);
        };
        let mut errors = Vec::new();
        let mut text = |field: &str| match object.get(field) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(strip(&collapse_space(s)).to_owned()).filter(|s| !s.is_empty()),
            Some(_) => {
                errors.push(InputError::at(field, "Input should be a valid string"));
                None
            }
        };
        let query = text("query");
        let given = text("jurisdiction");
        let code = given.as_deref().and_then(jurisdiction);
        if given.is_some() && code.is_none() {
            errors.push(InputError::at("jurisdiction", "Input should be a country code, e.g. gb or us-de"));
        }
        let max_companies = int(object, "max_companies", (1, MAX_COMPANIES, 3), &mut errors);
        let max_results = int(object, "max_results", (1, MAX_RESULTS, 10), &mut errors);
        let max_subsidiaries = int(object, "max_subsidiaries", (0, MAX_SUBSIDIARIES, 50), &mut errors);
        let include_former = match object.get("include_former").filter(|v| !v.is_null()).map(lax::boolean) {
            None => true,
            Some(Ok(yes)) => yes,
            Some(Err(message)) => {
                errors.push(InputError::at("include_former", message));
                true
            }
        };
        let lookup = match query.as_deref() {
            None if errors.iter().any(|e| e.loc.first().is_some_and(|l| *l == "query".into())) => None,
            None => {
                errors.push(InputError::at("query", "Field required"));
                None
            }
            Some(q) if len(q) > MAX_QUERY_CHARS => {
                errors.push(InputError::at(
                    "query",
                    format!("String should have at most {MAX_QUERY_CHARS} characters"),
                ));
                None
            }
            Some(q) => read(q, code.as_deref()).map_err(|m| errors.push(InputError::at("query", m))).ok(),
        };
        match (query, lookup) {
            (Some(query), Some(lookup)) if errors.is_empty() => Ok(Self {
                query,
                jurisdiction: code,
                max_companies,
                max_results,
                max_subsidiaries,
                include_former,
                lookup,
            }),
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }

    fn json_schema() -> Value {
        json!({
            "title": "CompanyInput",
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string", "maxLength": MAX_QUERY_CHARS, "title": "Company",
                    "description": "A name, a UK company number (00445790), an LEI, or another country's \
                                    number after its code (fr:552 100 554)",
                },
                "jurisdiction": {
                    "anyOf": [{"type": "string"}, {"type": "null"}], "default": null,
                    "title": "Jurisdiction",
                    "description": "Only companies registered here, e.g. gb, de or us-de",
                },
                "max_companies": {
                    "type": "integer", "default": 3, "minimum": 1, "maximum": MAX_COMPANIES,
                    "title": "Max companies",
                    "description": "How many companies of exactly this name to look up in full",
                },
                "max_results": {
                    "type": "integer", "default": 10, "minimum": 1, "maximum": MAX_RESULTS,
                    "title": "Max search results", "description": "Read from each register for a name",
                },
                "max_subsidiaries": {
                    "type": "integer", "default": 50, "minimum": 0, "maximum": MAX_SUBSIDIARIES,
                    "title": "Max subsidiaries", "description": "Direct ones, from GLEIF",
                },
                "include_former": {
                    "type": "boolean", "default": true, "title": "Former officers and owners",
                    "description": "Add them to the graph too, with their end dates",
                },
            },
        })
    }
}
