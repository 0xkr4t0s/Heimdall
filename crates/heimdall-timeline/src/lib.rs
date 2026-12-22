//! Layer 4 of the Heimdall backend (docs/02 §5.1, card W1.4): the verified-time timeline (MV-018).
//!
//! For each media item of a case it gathers every time claim the case holds (dates in the file, the
//! platform's upload date, dated pages with the same picture, when Heimdall saved it, sun checks,
//! scene clues, imagery dates), each with its evidence and a trust level, and works out when the
//! media was made as far as the claims agree. The rules are in docs/03 §7.
//!
//! - [`span`]: spans of time and sets of them.
//! - [`claim`]: one source each, read into [`Claim`]s (pure).
//! - [`estimate`]: which claims fit, which contradict each other, and the two estimates (pure).
//! - [`store`]: what the case holds, read on the caller's connection.
//! - [`routes`]: `GET /cases/{case_id}/timeline`.
//!
//! Nothing is stored: the timeline is computed on each call, so it always shows the case as it is.

pub mod claim;
pub mod estimate;
pub mod routes;
pub mod span;
pub mod store;

pub use claim::{Claim, Kind, Provenance, Relation, Trust, Zone};
pub use estimate::{Estimate, resolve};
pub use routes::router;
pub use span::Span;
pub use store::{MediaKind, MediaTimeline, case_timeline, media_timeline};
