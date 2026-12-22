//! What a run looks up: one public IP address.

use heimdall_adapter_sdk::{AdapterInput, InputError, check_public_url};
use heimdall_ftm::normalize;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInput {
    /// Normalised as the graph holds an address; never a private one.
    pub ip: String,
}

fn read_ip(text: &str) -> Result<String, String> {
    let ip = normalize::ip(text).map_err(|_| "Input should be an IP address".to_owned())?;
    let host = if ip.contains(':') { format!("[{ip}]") } else { ip.clone() };
    check_public_url(&format!("http://{host}/")).map_err(|_| "not a public IP address".to_owned())?;
    Ok(ip)
}

impl AdapterInput for HostInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of HostInput",
            )]);
        };
        match object.get("ip") {
            None | Some(Value::Null) => Err("Field required".to_owned()),
            Some(Value::String(text)) => read_ip(text),
            Some(_) => Err("Input should be a valid string".to_owned()),
        }
        .map(|ip| Self { ip })
        .map_err(|message| vec![InputError::at("ip", message)])
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"ip": self.ip}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "HostInput",
            "type": "object",
            "properties": {
                "ip": {
                    "type": "string", "maxLength": 45, "title": "IP address",
                    "description": "Each lookup costs one credit of the Censys account",
                },
            },
            "required": ["ip"],
        })
    }
}
