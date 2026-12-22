//! What the agent runtime gives every round (13 §4.2).

use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_geoint_types::lax;
use serde_json::{Value, json};

const ID_PATTERN: &str = "^[0-9A-HJKMNP-TV-Z]{26}$";

/// One round of one investigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundInput {
    /// A ULID.
    pub investigation_id: String,
    /// 1 or more.
    pub round: i64,
}

fn is_ulid(text: &str) -> bool {
    text.len() == 26
        && text.bytes().all(|b| {
            b.is_ascii_digit() || (b.is_ascii_uppercase() && !matches!(b, b'I' | b'L' | b'O' | b'U'))
        })
}

impl AdapterInput for RoundInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")]);
        };
        let investigation_id = match object.get("investigation_id") {
            None => Err(InputError::at("investigation_id", "Field required")),
            Some(Value::String(text)) if is_ulid(text) => Ok(text.clone()),
            Some(_) => {
                Err(InputError::at("investigation_id", format!("String should match pattern '{ID_PATTERN}'")))
            }
        };
        let round = match object.get("round").map(lax::int) {
            None => Err(InputError::at("round", "Field required")),
            Some(Ok(n)) if n >= 1 => Ok(n),
            Some(Ok(_)) => Err(InputError::at("round", "Input should be greater than or equal to 1")),
            Some(Err(msg)) => Err(InputError::at("round", msg)),
        };
        match (investigation_id, round) {
            (Ok(investigation_id), Ok(round)) => Ok(Self { investigation_id, round }),
            (a, b) => Err(a.err().into_iter().chain(b.err()).collect()),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"investigation_id": self.investigation_id, "round": self.round}))
    }

    fn json_schema() -> Value {
        json!({
            "description": "What the agent runtime gives every round (13 \u{a7}4.2).",
            "properties": {
                "investigation_id": {"pattern": ID_PATTERN, "title": "Investigation Id", "type": "string"},
                "round": {"minimum": 1, "title": "Round", "type": "integer"},
            },
            "required": ["investigation_id", "round"],
            "title": "RoundInput",
            "type": "object",
        })
    }
}
