//! The AI evaluation (08 §6, AI-007; card R23): how well extraction does on a fixed corpus. Port of
//! `backend/heimdall/ai_eval/`.
//!
//! [`corpus`] loads the documents in `backend/tests/ai_eval/corpus/` and what a correct extraction
//! finds in each, [`score`] compares the model's answers with them (entity and relation precision
//! and recall, citation validity) and checks the merge gate, and [`run`] asks a provider about every
//! document the way `ai_extract` does, through the adapter catalogue
//! (`heimdall_adapters::ai_extract`: its chunking, prompt, output schema, quote location and plan).
//! `heimdall ai-eval` (in `heimdall-cli`) runs it.
//!
//! [`geoint_eval`] is the other evaluation: the geolocation agent on photos with a known position
//! (docs/13 §10, GEO-021), run by `heimdall geoint-eval`.

pub mod corpus;
mod expected;
pub mod geoint_eval;
pub mod py;
pub mod run;
pub mod score;
pub mod testing;

pub use corpus::{CorpusError, Document, ExpectedDoc, ExpectedEntity, ExpectedRelation};
pub use run::{BaselineError, EvalError, Report, RunConfig, evaluate, read_baseline, write_baseline};
pub use score::{DocScore, Totals, gate, score_doc, totals};
