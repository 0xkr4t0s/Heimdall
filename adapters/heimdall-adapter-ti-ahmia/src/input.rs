//! What a run searches for.

use heimdall_adapter_sdk::pystr::{collapse_space, len, strip};
use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_geoint_types::lax;
use serde_json::{Value, json};

pub const MAX_QUERY_CHARS: usize = 200;
pub const MAX_RESULTS: i64 = 200;
pub const DEFAULT_RESULTS: i64 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnionSearchInput {
    /// The search terms, their spaces collapsed.
    pub query: String,
    /// Pages kept per engine.
    pub max_results: i64,
}

impl AdapterInput for OnionSearchInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of OnionSearchInput",
            )]);
        };
        let mut errors = Vec::new();
        let query = match object.get("query") {
            None => Err("Field required".to_owned()),
            Some(Value::String(s)) => match strip(&collapse_space(s)) {
                "" => Err("String should have at least 1 character".to_owned()),
                q if len(q) > MAX_QUERY_CHARS => {
                    Err(format!("String should have at most {MAX_QUERY_CHARS} characters"))
                }
                q => Ok(q.to_owned()),
            },
            Some(_) => Err("Input should be a valid string".to_owned()),
        }
        .unwrap_or_else(|message| {
            errors.push(InputError::at("query", message));
            String::new()
        });
        let max_results = match object.get("max_results") {
            None | Some(Value::Null) => DEFAULT_RESULTS,
            Some(value) => lax::int(value)
                .and_then(|n| {
                    if (1..=MAX_RESULTS).contains(&n) {
                        Ok(n)
                    } else {
                        Err(format!("Input should be between 1 and {MAX_RESULTS}"))
                    }
                })
                .unwrap_or_else(|message| {
                    errors.push(InputError::at("max_results", message));
                    0
                }),
        };
        if errors.is_empty() { Ok(Self { query, max_results }) } else { Err(errors) }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"query": self.query, "max_results": self.max_results}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "OnionSearchInput",
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string", "minLength": 1, "maxLength": MAX_QUERY_CHARS,
                    "title": "Search terms",
                    "description": "Words, a name, a domain or an address to look for on onion services",
                },
                "max_results": {
                    "type": "integer", "default": DEFAULT_RESULTS, "minimum": 1, "maximum": MAX_RESULTS,
                    "title": "Max results", "description": "Pages kept per search engine",
                },
            },
        })
    }
}
