//! The job input: which accounts, and where each one's avatar is.

use heimdall_adapter_sdk::{AdapterInput, InputError, LocPart};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Accounts per run. The job runner adds as many runs as it takes.
pub const MAX_ACCOUNTS: usize = 100;
/// As every URL input of the other adapters.
pub const URL_MAX_LENGTH: usize = 2083;

/// One account's avatar, as the search listed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountUrl {
    /// The `UserAccount` entity.
    pub account: String,
    pub platform: String,
    pub username: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvatarInput {
    pub accounts: Vec<AccountUrl>,
}

fn check_url(text: &str) -> Result<String, String> {
    if text.len() > URL_MAX_LENGTH {
        return Err(format!("URL should have at most {URL_MAX_LENGTH} characters"));
    }
    let parsed = url::Url::parse(text).map_err(|e| format!("Input should be a valid URL, {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("URL scheme should be 'http' or 'https'".to_owned());
    }
    Ok(parsed.into())
}

fn text_field(item: &Value, name: &str) -> Result<String, String> {
    match item.get(name) {
        None => Err("Field required".to_owned()),
        Some(Value::String(s)) if s.trim().is_empty() => {
            Err("String should have at least 1 character".to_owned())
        }
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err("Input should be a valid string".to_owned()),
    }
}

impl AdapterInput for AvatarInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")]);
        };
        let items = match object.get("accounts") {
            None => return Err(vec![InputError::at("accounts", "Field required")]),
            Some(Value::Array(items)) => items,
            Some(_) => return Err(vec![InputError::at("accounts", "Input should be a valid list")]),
        };
        if items.is_empty() || items.len() > MAX_ACCOUNTS {
            return Err(vec![InputError::at(
                "accounts",
                format!("List should have 1 to {MAX_ACCOUNTS} items, not {}", items.len()),
            )]);
        }
        let mut errors = Vec::new();
        let mut accounts = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let mut field = |name: &str| {
                let value = text_field(item, name);
                let value = if name == "url" { value.and_then(|u| check_url(&u)) } else { value };
                value.unwrap_or_else(|message| {
                    let loc: Vec<LocPart> = vec!["accounts".into(), i.into(), name.into()];
                    errors.push(InputError::new(loc, message));
                    String::new()
                })
            };
            accounts.push(AccountUrl {
                account: field("account"),
                platform: field("platform"),
                username: field("username"),
                url: field("url"),
            });
        }
        if errors.is_empty() { Ok(Self { accounts }) } else { Err(errors) }
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }

    fn json_schema() -> Value {
        let text = |title: &str| json!({"title": title, "type": "string", "minLength": 1});
        json!({
            "title": "AvatarInput",
            "type": "object",
            "required": ["accounts"],
            "properties": {
                "accounts": {
                    "title": "Accounts and their avatars",
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_ACCOUNTS,
                    "items": {
                        "title": "AccountUrl",
                        "type": "object",
                        "required": ["account", "platform", "username", "url"],
                        "properties": {
                            "account": text("Account entity"),
                            "platform": text("Platform"),
                            "username": text("Username"),
                            "url": {
                                "title": "Avatar URL",
                                "type": "string",
                                "format": "uri",
                                "minLength": 1,
                                "maxLength": URL_MAX_LENGTH,
                            },
                        },
                    },
                },
            },
        })
    }
}
