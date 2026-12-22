//! Layer 3 of the Heimdall backend (docs/02 §5.1, card Q1b): CSV and Excel files that are evidence of a
//! case, read, mapped, previewed and loaded as entities and links (GRAPH-009).
//!
//! - [`table`]: a file as one table: its kind, its sheets, its header, its rows. [`text`] reads text files.
//! - [`value`]: dates and numbers as people write them.
//! - [`profile`]: what each column holds, by rules.
//! - [`mapping`]: what the columns mean, as data, held to the FollowTheMoney model.
//! - [`propose`]: a first mapping from the names of the columns.
//! - [`fill`]: rows into the `heimdall_graph::imports::Batch` that `heimdall-graph` loads and can undo.
//! - [`saved`]: mappings kept for the next file with the same columns.
//! - [`routes`]: the HTTP routes (docs/07 §2).

mod error;
pub mod fill;
pub mod mapping;
pub mod profile;
pub mod propose;
pub mod routes;
pub mod saved;
pub mod table;
pub mod text;
pub mod value;

pub use error::{Result, TableError};
pub use mapping::Mapping;
pub use routes::router;
pub use table::{Reading, Table};
