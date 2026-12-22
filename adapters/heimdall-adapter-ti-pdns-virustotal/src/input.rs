//! What a run looks up: one domain or one public IP address.

use heimdall_adapter_sdk::{AdapterInput, InputError, check_public_url};
use heimdall_ftm::normalize;
use heimdall_geoint_types::lax;
use serde_json::{Value, json};

pub const MAX_RESULTS: i64 = 400;
const DEFAULT_RESULTS: i64 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Normalised as the graph holds a domain.
    Domain(String),
    /// Normalised as the graph holds an address; never a private one.
    Ip(String),
}

impl Target {
    pub fn as_str(&self) -> &str {
        match self {
            Target::Domain(name) => name,
            Target::Ip(ip) => ip,
        }
    }

    fn read(text: &str) -> Result<Self, String> {
        if let Ok(ip) = normalize::ip(text) {
            let host = if ip.contains(':') { format!("[{ip}]") } else { ip.clone() };
            return match check_public_url(&format!("http://{host}/")) {
                Ok(()) => Ok(Target::Ip(ip)),
                Err(_) => Err("not a public IP address".to_owned()),
            };
        }
        match normalize::domain(text) {
            // A bare word is an internal host name or a typing mistake, never a domain with a history.
            Ok(name) if name.contains('.') => Ok(Target::Domain(name)),
            _ => Err("Input should be a domain name or an IP address".to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassiveDnsInput {
    pub target: Target,
    /// Resolutions kept; VirusTotal lists 40 a request.
    pub max_results: usize,
}

impl AdapterInput for PassiveDnsInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of PassiveDnsInput",
            )]);
        };
        let mut errors = Vec::new();
        let target = match object.get("target") {
            None | Some(Value::Null) => Err("Field required".to_owned()),
            Some(Value::String(text)) => Target::read(text),
            Some(_) => Err("Input should be a valid string".to_owned()),
        }
        .map_err(|message| errors.push(InputError::at("target", message)));
        let max_results = match object.get("max_results").filter(|v| !v.is_null()).map(lax::int) {
            None => Ok(DEFAULT_RESULTS),
            Some(Ok(n)) if (1..=MAX_RESULTS).contains(&n) => Ok(n),
            Some(Ok(_)) => Err(format!("Input should be between 1 and {MAX_RESULTS}")),
            Some(Err(message)) => Err(message.to_string()),
        }
        .map_err(|message| errors.push(InputError::at("max_results", message)));
        match (target, max_results) {
            (Ok(target), Ok(n)) => Ok(Self { target, max_results: usize::try_from(n).unwrap_or(1) }),
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"target": self.target.as_str(), "max_results": self.max_results}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "PassiveDnsInput",
            "type": "object",
            "properties": {
                "target": {
                    "type": "string", "maxLength": 253, "title": "Domain or IP address",
                    "description": "A domain gives the addresses it has had; an address, the domains that pointed at it",
                },
                "max_results": {
                    "type": "integer", "default": DEFAULT_RESULTS, "minimum": 1, "maximum": MAX_RESULTS,
                    "title": "Max results", "description": "Each 40 cost one request of the key's daily quota",
                },
            },
            "required": ["target"],
        })
    }
}
