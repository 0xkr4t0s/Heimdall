//! What a run looks up: one email address.

use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_ftm::{PropertyType, normalize};
use heimdall_geoint_types::lax;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreachInput {
    /// Normalised (03 §3): lower case, the host in IDNA form.
    pub email: String,
    /// Also breaches Have I Been Pwned lists without having verified them.
    pub include_unverified: bool,
}

impl AdapterInput for BreachInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of BreachInput",
            )]);
        };
        let mut errors = Vec::new();
        let email = match object.get("email") {
            None => Err("Field required"),
            Some(Value::String(s)) => normalize::email(s)
                .ok()
                // One the graph can't hold is refused here, before the lookup is paid for.
                .filter(|email| PropertyType::Email.clean(email).is_some())
                .ok_or("Input should be an email address"),
            Some(_) => Err("Input should be a valid string"),
        }
        .map_err(|message| errors.push(InputError::at("email", message)))
        .unwrap_or_default();
        let include_unverified = match object.get("include_unverified") {
            None => true,
            Some(value) => lax::boolean(value)
                .map_err(|message| errors.push(InputError::at("include_unverified", message)))
                .unwrap_or_default(),
        };
        if errors.is_empty() { Ok(Self { email, include_unverified }) } else { Err(errors) }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"email": self.email, "include_unverified": self.include_unverified}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "BreachInput",
            "type": "object",
            "properties": {
                "email": {"type": "string", "title": "Email address"},
                "include_unverified": {
                    "type": "boolean", "default": true, "title": "Include unverified breaches",
                    "description": "Also breaches whose data Have I Been Pwned could not confirm as real",
                },
            },
            "required": ["email"],
        })
    }
}
