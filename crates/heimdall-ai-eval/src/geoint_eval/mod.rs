//! The geolocation evaluation (GEO-021, card MG.11a; docs/13 §10): how close the geolocation agent
//! gets on photos whose position is known.
//!
//! [`corpus`] reads and checks a corpus directory (`manifest.jsonl`, the photos, reference chains and
//! recorded tool calls), [`bench`] runs the real agent runtime on each photo in a scratch database,
//! answering tool calls from [`recordings`] (or running them for real and recording them),
//! [`score`] measures the answers and checks the gate against the stored baseline, and [`judge`]
//! compares the agent's reasoning with a person's. [`record`] keeps everything a run left behind.
//! `heimdall geoint-eval` (in `heimdall-cli`) runs it.

pub mod bench;
pub mod corpus;
pub mod judge;
pub mod record;
pub mod recordings;
pub mod score;

pub use bench::{Bench, BenchError, BenchParts, Part, Record, evaluate};
pub use corpus::{CorpusError, Item, fingerprint, load};
pub use score::{Photo, Report, Setup, Summary, gate, read_baseline, write_baseline};
