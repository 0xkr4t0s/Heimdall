//! The recording: every exchange `scripts/rust_parity/contract_api.py` took from the Python API.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::json::{Json, JsonError};

/// The recording this crate ships: the Python API at the commit the file was last regenerated on.
const BUNDLED: &str = include_str!("../recording/api.json");

/// A recording file this crate can't use.
#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    #[error(transparent)]
    Json(#[from] JsonError),
    #[error("the recording is version {0}; this harness reads version 1")]
    Version(String),
    #[error("the recording is malformed at {0}")]
    Shape(String),
}

/// A sitting with the API: the exchanges in order, and what they need of the server.
#[derive(Debug, Clone)]
pub struct Recording {
    /// The operator account the server under test must have. The password is made up.
    pub operator: Operator,
    /// Operation id → the statuses recorded for it, for every operation of the OpenAPI document.
    pub coverage: BTreeMap<String, Vec<u16>>,
    pub exchanges: Vec<Exchange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    pub username: String,
    pub password: String,
}

/// One request and the answer the Python API gave.
#[derive(Debug, Clone)]
pub struct Exchange {
    /// Unique in the recording, e.g. `evidence/upload-image`.
    pub name: String,
    /// The answer comes once background work is done: ask again until it matches.
    pub poll: bool,
    pub request: Request,
    pub response: Response,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// Path as sent, percent-encoded where the recording was, with `{{…}}` variables.
    pub path: String,
    /// Query pairs before encoding.
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: RequestBody,
}

#[derive(Debug, Clone)]
pub enum RequestBody {
    None,
    Json(Json),
    Text(String),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// The headers that are part of the contract, lower-case names, in the order they were sent.
    pub headers: Vec<(String, String)>,
    pub body: ResponseBody,
}

#[derive(Debug, Clone)]
pub enum ResponseBody {
    None,
    Json(Json),
    /// A server-sent event stream that ended.
    Sse(Vec<SseEvent>),
    Text(String),
    /// Anything else, by digest.
    Bytes {
        sha256: String,
        size: u64,
    },
}

/// One event of a stream: its fields in order, with `data` read as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub fields: Vec<(String, String)>,
    pub data: Option<Json>,
}

impl Recording {
    /// The recording shipped with this crate.
    pub fn bundled() -> Result<Self, RecordingError> {
        Self::parse(BUNDLED)
    }

    /// Reads a recording file.
    pub fn parse(text: &str) -> Result<Self, RecordingError> {
        let doc = Json::parse(text)?;
        match doc.get("version") {
            Some(Json::Number(v)) if v == "1" => {}
            Some(other) => return Err(RecordingError::Version(other.to_string())),
            None => return Err(RecordingError::Version("missing".into())),
        }
        let operator = field(&doc, "operator", "$")?;
        let operator = Operator {
            username: string(operator, "username", "$.operator")?,
            password: string(operator, "password", "$.operator")?,
        };
        let mut coverage = BTreeMap::new();
        for (operation, statuses) in object(field(&doc, "coverage", "$")?, "$.coverage")? {
            let at = format!("$.coverage.{operation}");
            let statuses = array(statuses, &at)?.iter().map(|s| status(s, &at)).collect::<Result<_, _>>()?;
            coverage.insert(operation.clone(), statuses);
        }
        let mut exchanges = Vec::new();
        for (i, item) in array(field(&doc, "exchanges", "$")?, "$.exchanges")?.iter().enumerate() {
            exchanges.push(exchange(item, &format!("$.exchanges[{i}]"))?);
        }
        Ok(Self { operator, coverage, exchanges })
    }
}

fn shape(at: &str, what: &str) -> RecordingError {
    RecordingError::Shape(format!("{at}: {what}"))
}

fn field<'a>(value: &'a Json, key: &str, at: &str) -> Result<&'a Json, RecordingError> {
    value.get(key).ok_or_else(|| shape(at, &format!("no `{key}`")))
}

fn string(value: &Json, key: &str, at: &str) -> Result<String, RecordingError> {
    field(value, key, at)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| shape(at, &format!("`{key}` is not text")))
}

fn array<'a>(value: &'a Json, at: &str) -> Result<&'a [Json], RecordingError> {
    value.as_array().ok_or_else(|| shape(at, "not a list"))
}

fn object<'a>(value: &'a Json, at: &str) -> Result<&'a [(String, Json)], RecordingError> {
    value.as_object().ok_or_else(|| shape(at, "not an object"))
}

fn status(value: &Json, at: &str) -> Result<u16, RecordingError> {
    value.as_u64().and_then(|s| u16::try_from(s).ok()).ok_or_else(|| shape(at, "not a status"))
}

fn pairs(value: &Json, at: &str) -> Result<Vec<(String, String)>, RecordingError> {
    array(value, at)?
        .iter()
        .map(|pair| match pair.as_array() {
            Some([Json::String(name), Json::String(value)]) => Ok((name.clone(), value.clone())),
            _ => Err(shape(at, "not a [name, value] pair")),
        })
        .collect()
}

fn exchange(item: &Json, at: &str) -> Result<Exchange, RecordingError> {
    let request = field(item, "request", at)?;
    let response = field(item, "response", at)?;
    let request_at = format!("{at}.request");
    let response_at = format!("{at}.response");
    Ok(Exchange {
        name: string(item, "name", at)?,
        poll: item.get("poll") == Some(&Json::Bool(true)),
        request: Request {
            method: string(request, "method", &request_at)?,
            path: string(request, "path", &request_at)?,
            query: match request.get("query") {
                Some(query) => pairs(query, &request_at)?,
                None => Vec::new(),
            },
            headers: pairs(field(request, "headers", &request_at)?, &request_at)?,
            body: request_body(field(request, "body", &request_at)?, &request_at)?,
        },
        response: Response {
            status: status(field(response, "status", &response_at)?, &response_at)?,
            headers: pairs(field(response, "headers", &response_at)?, &response_at)?,
            body: response_body(field(response, "body", &response_at)?, &response_at)?,
        },
    })
}

fn request_body(body: &Json, at: &str) -> Result<RequestBody, RecordingError> {
    match string(body, "kind", at)?.as_str() {
        "none" => Ok(RequestBody::None),
        "json" => Ok(RequestBody::Json(field(body, "json", at)?.clone())),
        "text" => Ok(RequestBody::Text(string(body, "text", at)?)),
        "base64" => STANDARD
            .decode(string(body, "base64", at)?)
            .map(RequestBody::Bytes)
            .map_err(|_| shape(at, "`base64` does not decode")),
        other => Err(shape(at, &format!("unknown request body kind `{other}`"))),
    }
}

fn response_body(body: &Json, at: &str) -> Result<ResponseBody, RecordingError> {
    match string(body, "kind", at)?.as_str() {
        "none" => Ok(ResponseBody::None),
        "json" => Ok(ResponseBody::Json(field(body, "json", at)?.clone())),
        "text" => Ok(ResponseBody::Text(string(body, "text", at)?)),
        "sse" => {
            let mut events = Vec::new();
            for event in array(field(body, "events", at)?, at)? {
                let mut fields = Vec::new();
                let mut data = None;
                for (name, value) in object(event, at)? {
                    match (name.as_str(), value) {
                        ("data", value) => data = Some(value.clone()),
                        (_, Json::String(text)) => fields.push((name.clone(), text.clone())),
                        _ => return Err(shape(at, "an event field is not text")),
                    }
                }
                events.push(SseEvent { fields, data });
            }
            Ok(ResponseBody::Sse(events))
        }
        "bytes" => Ok(ResponseBody::Bytes {
            sha256: string(body, "sha256", at)?,
            size: field(body, "size", at)?.as_u64().ok_or_else(|| shape(at, "`size` is not a number"))?,
        }),
        other => Err(shape(at, &format!("unknown response body kind `{other}`"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_of_another_version_is_refused() {
        let err = Recording::parse(r#"{"version":2}"#).unwrap_err();
        assert_eq!(err.to_string(), "the recording is version 2; this harness reads version 1");
        assert!(matches!(Recording::parse("{}"), Err(RecordingError::Version(_))));
    }

    #[test]
    fn a_malformed_recording_names_the_place() {
        let text = r#"{"version":1,"operator":{"username":"o","password":"p"},"coverage":{},
            "exchanges":[{"name":"a","request":{"method":"GET","path":"/","headers":[],"body":{"kind":"odd"}},
            "response":{"status":200,"headers":[],"body":{"kind":"none"}}}]}"#;
        let err = Recording::parse(text).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the recording is malformed at $.exchanges[0].request: unknown request body kind `odd`"
        );
    }
}
