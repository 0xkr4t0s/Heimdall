//! Layer 3 of the Heimdall backend (docs/02 §5.1, card R16): cross-engine reverse-image result
//! fusion, ported from `heimdall/fusion/`, the read and promote half of `heimdall/jobs/promote.py`
//! and `jobs/thumbs.py`, and `heimdall/api/routes/fusion.py`.
//!
//! - [`hits`]: the `RevImgHit` engines store, read back as pydantic reads it.
//! - [`fuse`]: grouping by page and by thumbnail pHash, the MV-005 score and the order (pure).
//! - [`store`]: a job's hits, the case's thumbnail copies, which pages are already in the graph,
//!   and "add to graph" (MV-009), each on the caller's connection.
//! - [`routes`]: `GET /fusion/{job_id}`, `POST /fusion/{job_id}/graph`, `GET /thumbs`.
//! - [`url`]: `domain_of` and the `urlsplit` hostname it reads.
//!
//! Queuing a `media_thumbs` run after an engine run (`add_thumbs_run`) belongs to the job runner,
//! `heimdall-jobs` (R18), which uses [`store::case_thumbnails`] to skip copies the case holds.

mod error;
pub mod fuse;
pub mod hits;
pub mod routes;
pub mod store;
pub mod url;

pub use error::FusionError;
pub use fuse::{FuseError, FusedGroup, GroupHit, ScoreBreakdown, THUMBS_ADAPTER, Thumb, fuse};
pub use hits::{HIT_KIND, RevImgHit};
pub use routes::{FusionState, router};
pub use store::{AdapterKinds, StoredHit};
