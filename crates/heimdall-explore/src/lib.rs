//! Layer 3 of the Heimdall backend (docs/02 §5.1, card Q2a, ADR-0056): one typed query over the
//! entity graph, for one case or all (GRAPH-011).
//!
//! - [`query`]: the query as data: a [`Set`] of entities, how to show it, how to count it.
//! - [`check`]: a query held to the FollowTheMoney model, with errors that say what would work. Pure.
//! - [`sql`]: a checked set as SQL.
//! - [`run`]: a page of a set, its counts, its members.
//! - [`sets`]: saved sets, as a query or as a fixed list.
//! - [`vocabulary`]: the types and properties a query can name.
//! - [`routes`]: the HTTP routes (docs/07 §2).
//!
//! The crate only reads the graph. What it writes are its saved sets.

pub mod across;
pub mod check;
mod error;
pub mod query;
pub mod routes;
pub mod run;
pub mod same;
pub mod sets;
pub mod sql;
pub mod vocabulary;

pub use error::{ExploreError, Result};
pub use query::{Count, Set, Test, View};
pub use routes::router;
pub use run::Asked;
