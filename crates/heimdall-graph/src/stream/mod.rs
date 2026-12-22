//! FollowTheMoney entity streams (GRAPH-008): a case's entities as JSON lines, one entity a line
//! (`{"id", "schema", "properties", ...}`), the form `ftm`, OpenAleph and OpenSanctions read and
//! write. [`export`] writes a case; [`import`] states a stream's entities as the operator's, with
//! the stream's file as evidence.
//!
//! Python has no such code to match: the format is held to the `followthemoney` library instead
//! (`tests/fixtures/stream/`, see the README).

mod export;
mod import;
mod read;

pub use export::{Export, Vocabulary, export, export_selected};
pub use import::{ImportReport, import};
pub use read::{ImportProblem, MAX_ENTITIES, MAX_FILE_BYTES, MAX_VALUES, Stream, read};
