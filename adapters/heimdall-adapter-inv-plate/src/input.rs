//! What a run reads: a plate, its country and, where states give plates out, the state.

use heimdall_adapter_sdk::pystr::{collapse_space, strip};
use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_core::plates::{self, COUNTRIES_WITH_STATES, MAX_PLATE};
use heimdall_ftm::PropertyType;
use serde::Serialize;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlateInput {
    /// Its letters and digits, upper case.
    pub plate: String,
    /// ISO 3166-1 alpha-2, upper case.
    pub country: String,
    /// `CA`, `NSW`: only where [`COUNTRIES_WITH_STATES`] says so.
    pub state: Option<String>,
    /// Ask every service that has a key, also when one has answered already.
    pub all_services: bool,
}

impl PlateInput {
    /// What identifies the plate: `gb:AB12CDE`, `us-ca:7ABC123`. It is also an input for `plate`.
    pub fn record(&self) -> String {
        let country = self.country.to_lowercase();
        match &self.state {
            Some(state) => format!("{country}-{}:{}", state.to_lowercase(), self.plate),
            None => format!("{country}:{}", self.plate),
        }
    }
}

/// `GB` for `gb`, `uk` and `United Kingdom`.
fn country(text: &str) -> Option<String> {
    let cleaned = PropertyType::Country.clean(text).and_then(|code| plates::country_code(&code));
    cleaned.or_else(|| plates::country_code(text).filter(|code| code == "GB"))
}

fn text(object: &Map<String, Value>, field: &str, errors: &mut Vec<InputError>) -> Option<String> {
    match object.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(strip(&collapse_space(s)).to_owned()).filter(|s| !s.is_empty()),
        Some(_) => {
            errors.push(InputError::at(field, "Input should be a valid string"));
            None
        }
    }
}

/// `gb` and `AB12 CDE` of `gb:AB12 CDE`; `us`, `ca` and the plate of `us-ca:7ABC123`.
fn prefixed(text: &str) -> Option<(&str, Option<&str>, &str)> {
    let (place, plate) = text.split_once(':')?;
    let place = place.trim();
    let (country, state) = match place.split_once('-') {
        Some((country, state)) => (country, Some(state)),
        None => (place, None),
    };
    plates::country_code(country).map(|_| (country, state, plate))
}

impl AdapterInput for PlateInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of PlateInput",
            )]);
        };
        let mut errors = Vec::new();
        let given = text(object, "plate", &mut errors);
        let mut place = text(object, "country", &mut errors);
        let mut state = text(object, "state", &mut errors);
        let all_services = match object.get("all_services") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(yes)) => *yes,
            Some(_) => {
                errors.push(InputError::at("all_services", "Input should be a valid boolean"));
                false
            }
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        let mut plate = given.as_deref().unwrap_or_default();
        if let Some((country, its_state, rest)) = prefixed(plate).filter(|_| place.is_none()) {
            place = Some(country.to_owned());
            state = state.or_else(|| its_state.map(str::to_owned));
            plate = rest;
        }

        let gaps = |c: char| matches!(c, '?' | '*' | '_');
        let plate = match plates::normalize(plate) {
            _ if given.is_none() => Err("Field required"),
            _ if plate.contains(gaps) => Err("Every character is needed to look a plate up"),
            Some(plate) if (1..=MAX_PLATE).contains(&plate.chars().count()) => Ok(plate),
            _ => Err("Not a number plate"),
        };
        let country = match place.as_deref().map(country) {
            None => Err("Give the plate's country".to_owned()),
            Some(None) => Err("Input should be a country, e.g. GB".to_owned()),
            Some(Some(code)) if plates::services_for(&code).next().is_none() => {
                Err(format!("No service here looks up plates of {code}"))
            }
            Some(Some(code)) => Ok(code),
        };
        let state = match (&country, state.map(|s| s.to_uppercase())) {
            (Ok(code), Some(state)) if COUNTRIES_WITH_STATES.contains(&code.as_str()) => {
                let short = (2..=3).contains(&state.len()) && state.bytes().all(|b| b.is_ascii_uppercase());
                if short { Ok(Some(state)) } else { Err("Input should be its short form, e.g. CA or NSW") }
            }
            (Ok(code), None) if COUNTRIES_WITH_STATES.contains(&code.as_str()) => {
                Err("States give out this country's plates: name the state, e.g. CA or NSW")
            }
            _ => Ok(None),
        };
        match (plate, country, state) {
            (Ok(plate), Ok(country), Ok(state)) => Ok(Self { plate, country, state, all_services }),
            (plate, country, state) => {
                errors.extend(plate.err().map(|e| InputError::at("plate", e)));
                errors.extend(country.err().map(|e| InputError::at("country", e)));
                errors.extend(state.err().map(|e| InputError::at("state", e)));
                Err(errors)
            }
        }
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }

    fn json_schema() -> Value {
        let optional = json!([{"type": "string"}, {"type": "null"}]);
        json!({
            "title": "PlateInput",
            "type": "object",
            "required": ["plate"],
            "properties": {
                "plate": {
                    "type": "string", "minLength": 1, "title": "Number plate",
                    "description": "As written, e.g. \"AB12 CDE\", or after its country's code: \"gb:AB12 CDE\"",
                },
                "country": {
                    "anyOf": optional, "default": null, "title": "Country",
                    "description": "Where the plate is from, e.g. \"GB\"",
                },
                "state": {
                    "anyOf": optional, "default": null, "title": "State or province",
                    "description": "Only for the US, Canada, Australia and Pakistan, e.g. \"CA\" or \"NSW\"",
                },
                "all_services": {
                    "type": "boolean", "default": false, "title": "Ask every service",
                    "description": "Also those that charge for a lookup when another has answered already",
                },
            },
        })
    }
}
