//! Layer 1 of the Heimdall backend (docs/02 §5.1, ADR-0043): what every crate with HTTP routes
//! shares, ported from `heimdall/api/problems.py` and `deps.py` and from the behaviour of the
//! Python API's framework that clients see.
//!
//! - [`problem`]: RFC 9457 problem details for every error response (docs/07 §1).
//! - [`params`]: query, path and header parameters, read and checked with FastAPI's error locations
//!   and pydantic's messages, every error of a request in one 422.
//! - [`body`]: JSON request bodies, read and checked the same way.
//! - [`session`]: the signed-in operator and the CSRF header (docs/06 §5).
//! - [`cookies`]: the `Cookie` header as Starlette reads it.
//! - [`security`]: the security headers on every response.
//! - [`fallback`]: what requests no route takes are answered.
//! - [`pagination`]: `{items, next_cursor}` pages and the cursors the Python routes write.
//! - [`sse`]: server-sent events.
//! - [`openapi`]: FastAPI's naming and default responses for the OpenAPI document.
//! - [`pyjson`]: `json.dumps`, `json.loads` and URL-safe base64 as Python writes and reads them.
//!
//! Per-request database transactions (`DbSession` in Python) belong to `heimdall-store`; this crate
//! sits beside it and doesn't use the database.

pub mod body;
pub mod cookies;
pub mod fallback;
pub mod openapi;
pub mod pagination;
pub mod params;
pub mod problem;
pub mod pyjson;
pub mod security;
pub mod session;
pub mod sse;

pub use body::{Json, RawBody};
pub use pagination::{Page, decode_cursor, encode_cursor};
pub use params::{FloatRule, IntRule, PathParams, QueryParams, StrRule, Validator};
pub use problem::{FieldError, LocPart, Problem};
pub use session::{Operator, SessionStore, Sessions, SignedIn, require_operator};
