//! Layer 4 of the Heimdall backend (docs/02 §5.1, cards W1.4 and W1.12): the verified-time
//! timeline (MV-018) and the incident view (MV-019).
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
//! - [`incident`]: the media of one event with their confirmed locations and times (docs/03 §8).
//! - [`routes`]: `/cases/{case_id}/timeline` and `/cases/{case_id}/incidents`.
//!
//! Both are computed on each call, so they always show the case as it is. The only thing stored is
//! the event itself, in the graph.

pub mod claim;
pub mod estimate;
pub mod incident;
pub mod routes;
pub mod span;
pub mod store;

pub use claim::{Claim, Kind, Provenance, Relation, Trust, Zone};
pub use estimate::{Estimate, resolve};
pub use incident::{
    ConfirmedLocation, Incident, IncidentList, LocatedMedia, case_incidents, incident, located_media,
};
pub use routes::router;
pub use span::Span;
pub use store::{MediaKind, MediaTimeline, case_timeline, media_timeline};
