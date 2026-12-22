//! Layer 3 of the Heimdall backend (docs/02 §5.1, card R16): cross-engine reverse-image result
//! fusion, ported from `heimdall/fusion/`, the read and promote half of `heimdall/jobs/promote.py`
//! and `jobs/thumbs.py`, and `heimdall/api/routes/fusion.py`.
//!
//! - [`hits`]: the `RevImgHit` engines store, read back as pydantic reads it.
//! - [`fuse`]: grouping by page and by thumbnail pHash, the MV-005 score and the order (pure).
//! - [`store`]: a job's hits, the case's thumbnail copies, which pages are already in the graph,
//!   and "add to graph" (MV-009), each on the caller's connection.
//! - [`post`]: the platform, account and time a post's address gives (pure).
//! - [`copies`]: the first-uploader finder (INV-010): the copies of an image or video that the case
//!   knows, ranked by earliest verified date, with the account that posted each.
//! - [`accounts`]: the account of a copy as a `UserAccount` linked to the media.
//! - [`routes`]: `GET /fusion/{job_id}`, `POST /fusion/{job_id}/graph`, `GET /thumbs`, and
//!   `GET /cases/{case_id}/copies/{sha256}` with `POST …/account`.
//! - [`url`]: `domain_of` and the `urlsplit` hostname it reads.
//!
//! Queuing a `media_thumbs` run after an engine run (`add_thumbs_run`) belongs to the job runner,
//! `heimdall-jobs` (R18), which uses [`store::case_thumbnails`] to skip copies the case holds.

pub mod accounts;
pub mod copies;
mod error;
pub mod fuse;
pub mod hits;
pub mod post;
pub mod routes;
pub mod store;
pub mod url;

pub use copies::{CaseCopies, MediaCopy};
pub use error::FusionError;
pub use fuse::{FuseError, FusedGroup, GroupHit, ScoreBreakdown, THUMBS_ADAPTER, Thumb, fuse};
pub use hits::{HIT_KIND, RevImgHit};
pub use routes::{FusionState, openapi, router};
pub use store::{AdapterKinds, StoredHit};
