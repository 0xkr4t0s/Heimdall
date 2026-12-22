//! Area alerts (GEO-007, ADR-0069): the operator is told when an aircraft or a ship enters or leaves an
//! area of interest, goes dark in it, or loiters there.
//!
//! Everything is read from the positions `heimdall-collector` stores; no source is asked. That collector
//! keeps only what lies in an area, plus the watched aircraft and ships wherever they are, so an unwatched
//! one that leaves simply stops being heard. [`presence`] tells that apart from going dark by where its
//! last position was taking it.
//!
//! - [`presence`]: one aircraft or ship and one area: what each position and each silence means (pure).
//! - [`store`]: what the operator wants to be told, per area.
//! - [`engine`]: [`Areas::tick`], every minute in the default worker.

pub mod engine;
pub mod presence;
pub mod store;

pub use engine::Areas;
pub use store::{AreaAlert, NewAreaAlert, Who};
