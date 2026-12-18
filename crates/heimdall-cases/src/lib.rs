//! Layer 3 of the Heimdall backend (docs/02 §5.1, card R15): cases, notes and the global search,
//! ported from `heimdall/cases/`, `heimdall/search/` and the routes of `api/routes/cases.py` and
//! `api/routes/search.py`.
//!
//! - [`service`]: cases and notes (CORE-001, CORE-002, CORE-010), each change audited in the
//!   caller's transaction (CORE-006).
//! - [`search`]: one ranked list over entities, notes, evidence text and job results (CORE-007).
//! - [`routes`]: the HTTP routes as one [`routes::router`], and their part of the OpenAPI document.
//!
//! Every function that touches the database takes the caller's `&mut PgConnection`, so the caller
//! decides where the transaction begins and ends, as a Python `AsyncSession` did. Parity with the
//! Python code is tested against what it wrote (`scripts/rust_parity/cases_fixtures.py`).

pub mod input;
pub mod pydantic;
pub mod pystr;
pub mod routes;
pub mod search;
pub mod service;

pub use routes::router;
pub use search::{Hit, Page, Segment, search};
pub use service::{Case, CaseChanges, CaseError, Note};
