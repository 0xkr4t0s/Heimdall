//! Layer 1 of the Heimdall backend (docs/02 §5.1, ADR-0045): the database.
//!
//! - [`db`]: the connection pool and transactions, for the runtime role and for the owner role.
//! - [`migrate`]: the migrations in `migrations/`, their runner, and `adopt` for a database the
//!   Python backend built.
//! - [`audit`]: the append-only, hash-chained audit log (05 §3, CORE-006).
//! - [`testing`]: scratch databases for the tests of this crate and of the crates above it.
//!
//! SQL is written by hand and checked against the schema when the crate is built (`sqlx::query!`);
//! there is no ORM. Crates above this one write their own queries the same way and take a
//! `&mut PgConnection`, so that a caller decides where the transaction begins and ends.

pub mod audit;
pub mod db;
pub mod migrate;
pub mod testing;

pub use db::Database;
pub use sqlx;
