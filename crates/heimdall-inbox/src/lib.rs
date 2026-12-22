//! Layer 5 of the Heimdall backend (docs/02 §5.1, card V3a): what waits for the operator across
//! cases (UI-007), with what is running now and what ended since a given time.
//!
//! - [`about`]: what a job or run works on, read from its input (pure).
//! - [`store`]: the reads, on the caller's connection.
//! - [`routes`]: `GET /inbox`.
//!
//! Everything is computed on each call from the rows other crates write. Nothing is stored here, and
//! an item is gone as soon as it is dealt with, wherever that happened.

pub mod about;
pub mod routes;
pub mod store;

pub use about::About;
pub use routes::router;
pub use store::{Finished, Running, Waiting};
