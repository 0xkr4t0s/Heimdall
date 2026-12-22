//! FollowTheMoney entity streams (GRAPH-008): a case's entities as JSON lines, one entity a line
//! (`{"id", "schema", "properties", ...}`), the form `ftm`, OpenAleph and OpenSanctions read and
//! write. [`export`] writes a case; [`read`] reads a file into the [`crate::imports::Batch`] that
//! [`crate::imports::load`] states as the operator's, with the file as evidence.
//!
//! Python has no such code to match: the format is held to the `followthemoney` library instead
//! (`tests/fixtures/stream/`, see the README).

mod export;
mod read;

/// The [`crate::imports::Load::kind`] of an entity stream.
pub const KIND: &str = "ftm";

pub use export::{Export, Vocabulary, export, export_selected};
pub use read::{MAX_FILE_BYTES, read};
