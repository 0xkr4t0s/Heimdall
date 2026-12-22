//! What a run reads: a number as written, with its country when it has no `+`.

use heimdall_adapter_sdk::pystr::{collapse_space, len, strip};
use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_ftm::PropertyType;
use heimdall_ftm::phone::{self, Number};
use serde_json::{Map, Value, json};

/// libphonenumber reads no longer text either.
const MAX_CHARS: usize = 250;

/// A number that could be read, so a run can't fail on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneInput {
    /// As given, its spaces collapsed.
    pub phone: String,
    /// ISO 3166 code, upper case.
    pub country: Option<String>,
    pub number: Number,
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

/// The region of a country's code or name (`GB`, `uk`, `United Kingdom`).
fn region(country: &str) -> Option<String> {
    let upper = country.to_uppercase();
    if phone::is_region(&upper) {
        return Some(upper);
    }
    PropertyType::Country.clean(country).map(|code| code.to_uppercase()).filter(|code| phone::is_region(code))
}

/// Reads the number. Without a country, a leading `00` counts as `+`: it is how most countries dial
/// abroad.
fn read(phone: &str, country: Option<&str>) -> Option<Number> {
    phone::parse(phone, country).or_else(|| {
        let rest = phone.strip_prefix("00").filter(|_| country.is_none())?;
        phone::parse(&format!("+{rest}"), None)
    })
}

impl AdapterInput for PhoneInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of PhoneInput",
            )]);
        };
        let mut errors = Vec::new();
        let phone = text(object, "phone", &mut errors);
        if phone.is_none() && errors.is_empty() {
            errors.push(InputError::at("phone", "Field required"));
        }
        if phone.as_deref().is_some_and(|p| len(p) > MAX_CHARS) {
            errors
                .push(InputError::at("phone", format!("String should have at most {MAX_CHARS} characters")));
        }
        let country = text(object, "country", &mut errors).and_then(|given| {
            let found = region(&given);
            if found.is_none() {
                errors.push(InputError::at("country", "Input should be a country with a numbering plan"));
            }
            found
        });
        let Some(phone) = phone.filter(|_| errors.is_empty()) else { return Err(errors) };
        match read(&phone, country.as_deref()) {
            Some(number) => Ok(Self { phone, country, number }),
            None => {
                let message = if country.is_none() && !phone.starts_with(['+', '\u{ff0b}']) {
                    "Not readable as a phone number: start it with + and the calling code, or give its country"
                } else {
                    "Not readable as a phone number"
                };
                Err(vec![InputError::at("phone", message)])
            }
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"phone": self.phone, "country": self.country}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "PhoneInput",
            "type": "object",
            "properties": {
                "phone": {
                    "type": "string", "minLength": 1, "maxLength": MAX_CHARS, "title": "Phone number",
                    "description": "As written, e.g. \"+44 20 7946 0018\" or \"020 7946 0018\"",
                },
                "country": {
                    "anyOf": [{"type": "string"}, {"type": "null"}], "default": null, "title": "Country",
                    "description": "Where the number would be dialled as written, e.g. \"GB\"; needed for a \
                                    number that doesn't start with +",
                },
            },
            "required": ["phone"],
        })
    }
}
