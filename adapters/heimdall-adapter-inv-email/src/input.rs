//! What a run looks up.

use std::sync::LazyLock;

use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_ftm::normalize;
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

const MAX_CHARS: usize = 254;
const NOT_AN_ADDRESS: &str =
    "Input should be an email address (letters, digits and ._%+- before the @; a full domain after it)";

/// What holehe's checks can carry; they paste the address into JSON and URLs unescaped.
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(r"^[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z0-9-]{2,}$").unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmailInput {
    /// Lower-case, its domain IDNA-encoded (03 §3).
    pub email: String,
    /// Also run the checks that the address's owner or the service can notice.
    pub thorough: bool,
}

fn address(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    normalize::email(text)
        .ok()
        .filter(|a| a.len() <= MAX_CHARS && ADDRESS.is_match(a))
        .ok_or_else(|| NOT_AN_ADDRESS.to_owned())
}

impl AdapterInput for EmailInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of EmailInput",
            )]);
        };
        let email = object.get("email").map_or_else(|| Err("Field required".to_owned()), address);
        let thorough = object.get("thorough").map_or(Ok(false), lax::boolean);
        match (email, thorough) {
            (Ok(email), Ok(thorough)) => Ok(Self { email, thorough }),
            (email, thorough) => Err([("email", email.err()), ("thorough", thorough.err())]
                .into_iter()
                .filter_map(|(field, message)| Some(InputError::at(field, message?)))
                .collect()),
        }
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }

    fn json_schema() -> Value {
        json!({
            "title": "EmailInput",
            "type": "object",
            "properties": {
                "email": {
                    "type": "string", "maxLength": MAX_CHARS, "title": "Email address",
                    "description": "Sent to about 110 services as a sign-up or sign-in check, and to Gravatar as a hash",
                },
                "thorough": {
                    "type": "boolean", "default": false, "title": "Also use checks that can be noticed",
                    "description": "Password recovery, sign-up and failed sign-in requests at 9 more services; \
                                    the owner of the address may get a message",
                },
            },
            "required": ["email"],
        })
    }
}
