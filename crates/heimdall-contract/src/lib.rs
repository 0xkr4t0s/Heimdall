//! The API contract of the Python backend, recorded, and the harness that replays it (card R7).
//!
//! The Rust API replaces the Python one in a single switch (ADR-0043, gate G3). What the frontend
//! depends on is then checked two ways: the OpenAPI document (`heimdall-api` holds it
//! to the committed `frontend/src/api/openapi.json`), and the answers, which must equal the ones Python
//! gave. This crate is the second check. `recording/openapi.json` is the document Python served, which
//! says what the recording has to cover; routes added in Rust are not in it.
//!
//! * [`Recording::bundled`] is one sitting with the Python API: some 350 exchanges over every route of
//!   the OpenAPI document, written by `scripts/rust_parity/contract_api.py`. Values that are new
//!   on every run (ids, timestamps, tokens) are written as variables ([`vars`]).
//! * [`Replay`] sends the recorded requests to a base URL and compares each answer: status, the
//!   recorded headers, and the body. JSON is compared by key, with numbers held to the form they
//!   were written in ([`json`]); event streams event by event; files by digest.
//! * [`Report`] lists every difference. A replay never stops early.
//!
//! ```no_run
//! # async fn check() -> Result<(), String> {
//! use heimdall_contract::{Recording, Replay};
//!
//! let recording = Recording::bundled().map_err(|e| e.to_string())?;
//! let report = Replay::new(recording, "http://127.0.0.1:8080")
//!     .and_then(|replay| replay.totp_secret("JBSWY3DPEHPK3PXP"))
//!     .map_err(|e| e.to_string())?
//!     .run()
//!     .await
//!     .map_err(|e| e.to_string())?;
//! report.into_result().map_err(|report| report.to_string())
//! # }
//! ```
//!
//! # The server under test
//!
//! The recording starts from an installation nobody has used, and a replay needs the same:
//!
//! * a database migrated from nothing and an empty Redis;
//! * default settings, plus a secrets key (`HEIMDALL_SECRETS_KEY`, any value), an empty evidence
//!   directory and an empty map directory; no Anthropic key, no Ollama, no imagery source;
//! * the operator of [`Recording::operator`] (username `operator`, a made-up password), whose TOTP
//!   secret is handed to [`Replay::totp_secret`];
//! * every adapter of the catalogue registered with no `HEIMDALL_ADAPTER__…` variables set, and a
//!   worker running, since jobs of `demo_echo` and of the AI adapters are started and awaited.
//!
//! A replay signs in twice. The second sign-in uses the next TOTP step, so nothing waits.
//!
//! # What the recording does not hold
//!
//! Routes whose success needs something outside the API are recorded with the answers they give
//! without it: an LLM (extraction, summary, suggestions, proposals, agent rounds), a search engine
//! run (fusion, thumbnails), a browser (capture, hand-off, the live-view WebSocket), basemap files
//! and an imagery source. [`Recording::coverage`] names the statuses each route was recorded with.
//! `content-length`, `date`, `server`, `etag` and `last-modified` are not part of the recording.

pub mod compare;
pub mod json;
pub mod recording;
pub mod replay;
pub mod totp;
pub mod vars;

pub use compare::{Answer, Difference, DifferenceKind, compare};
pub use json::{Json, JsonError};
pub use recording::{
    Exchange, Operator, Recording, RecordingError, Request, RequestBody, Response, ResponseBody, SseEvent,
};
pub use replay::{Outcome, Replay, ReplayError, Replayed, Report};
pub use totp::{BadSecret, Totp};
pub use vars::Vars;
