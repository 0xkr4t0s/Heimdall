//! Layer 2: the single operator's sign-in (NFR-002, docs/06 §5), ported from `heimdall/auth/` and
//! `heimdall/api/routes/auth.py`.
//!
//! - [`password`]: Argon2id hashes in libargon2's encoded form, read as argon2-cffi reads them, so
//!   the hashes the Python reference stored keep verifying.
//! - [`totp`]: pyotp's codes and the reference's replay-proof step check.
//! - [`service`]: create the operator, reset the authenticator, sign in (with the failed sign-in
//!   counter in Redis), resolve and end sessions; [`service::PgSessions`] is the session store
//!   `heimdall-http`'s operator guard asks.
//! - [`routes`]: `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/me`.
//!
//! The crate README lists what the port kept as Python does it although it looks wrong.

pub mod password;
mod pydigit;
pub mod pystr;
pub mod routes;
pub mod service;
pub mod totp;

pub use routes::{AuthState, openapi, router};
pub use service::{AuthError, CurrentOperator, NewOperator, NewSession, Operator, PgSessions};
