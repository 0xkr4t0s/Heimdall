//! RFC 9457 problem details for every error response (docs/07 §1). Ported from
//! `heimdall/api/problems.py`.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// The media type of every error response.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// The detail of a request that doesn't match its schema (422).
pub const VALIDATION_DETAIL: &str = "request does not match the schema";

const TYPE_BASE: &str = "https://heimdall.local/errors/";

/// The title of a status, as `TITLES` in the Python module; any other status is `Error`.
pub fn title(status: u16) -> &'static str {
    match status {
        400 => "Bad request",
        401 => "Sign-in required",
        403 => "Forbidden",
        404 => "Not found",
        409 => "Conflict",
        413 => "Too large",
        422 => "Invalid input",
        429 => "Too many requests",
        500 => "Server error",
        503 => "Unavailable",
        _ => "Error",
    }
}

/// The `type` URI of a status: its title in lower case, spaces to hyphens, commas dropped.
pub fn type_uri(status: u16) -> String {
    let slug = title(status).to_lowercase().replace(' ', "-").replace(',', "");
    format!("{TYPE_BASE}{slug}")
}

/// One part of an error location: a field name or a list index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LocPart {
    Key(String),
    Index(u64),
}

impl From<&str> for LocPart {
    fn from(key: &str) -> Self {
        Self::Key(key.to_owned())
    }
}

impl From<String> for LocPart {
    fn from(key: String) -> Self {
        Self::Key(key)
    }
}

impl From<usize> for LocPart {
    fn from(index: usize) -> Self {
        Self::Index(index as u64)
    }
}

/// One entry of a problem's `errors`: where (`loc`) and what (`msg`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    pub loc: Vec<LocPart>,
    pub msg: String,
}

impl FieldError {
    pub fn new(loc: impl IntoIterator<Item = impl Into<LocPart>>, msg: impl Into<String>) -> Self {
        Self { loc: loc.into_iter().map(Into::into).collect(), msg: msg.into() }
    }
}

/// An error response: raise it from a handler (`Err(Problem::new(404, "case not found"))`) and it
/// renders as `application/problem+json`, as `Problem` does in the Python API.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub status: u16,
    pub detail: String,
    pub errors: Vec<FieldError>,
}

impl Problem {
    pub fn new(status: u16, detail: impl Into<String>) -> Self {
        Self { status, detail: detail.into(), errors: Vec::new() }
    }

    pub fn with_errors(mut self, errors: Vec<FieldError>) -> Self {
        self.errors = errors;
        self
    }

    /// 422 for a request that doesn't match its schema, as the API's validation handler words it.
    pub fn invalid(errors: Vec<FieldError>) -> Self {
        Self::new(422, VALIDATION_DETAIL).with_errors(errors)
    }

    /// The body, as `problem_response` writes it: `type`, `title`, `status`, `detail` and, when there
    /// are any, `errors`; compact, non-ASCII kept as is.
    pub fn body(&self) -> String {
        #[derive(Serialize)]
        struct Body<'a> {
            r#type: String,
            title: &'static str,
            status: u16,
            detail: &'a str,
            #[serde(skip_serializing_if = "<[FieldError]>::is_empty")]
            errors: &'a [FieldError],
        }
        let body = Body {
            r#type: type_uri(self.status),
            title: title(self.status),
            status: self.status,
            detail: &self.detail,
            errors: &self.errors,
        };
        // Serialising strings, numbers and lists of them can't fail.
        serde_json::to_string(&body).unwrap_or_default()
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.detail)
    }
}

impl std::error::Error for Problem {}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (status, self.body()).into_response();
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        response
    }
}

/// 404 for a path no route has, as Starlette words it (`HTTPException(404)`).
pub fn not_found() -> Problem {
    Problem::new(404, "Not Found")
}

/// 405 for a method the path doesn't take, as Starlette words it. Starlette's `Allow` header is not
/// sent: the Python handler drops the exception's headers.
pub fn method_not_allowed() -> Problem {
    Problem::new(405, "Method Not Allowed")
}

/// The empty 204 a Python route with `status_code=204` sends; FastAPI still labels it
/// `application/json`.
pub fn no_content() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}
