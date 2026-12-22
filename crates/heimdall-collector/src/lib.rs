//! Layer 3 of the Heimdall backend (docs/02 §5.1, card W3.3): the collector process and flight
//! tracking (GEO-001, NFR-010, ADR-0053).
//!
//! The operator draws areas of interest and names aircraft to watch. The collector asks one of three
//! ADS-B services where they are, every `HEIMDALL_COLLECTOR__POLL_S` seconds, and keeps the positions
//! as a time series: each of them for the retention period, one per sampling interval for good.
//!
//! - [`area`]: the polygon of an area, and the circle a service is asked for (pure).
//! - [`adsb`]: a service's answer, read into [`Sighting`]s (pure).
//! - [`source`]: the services: their URLs, rate limits and errors.
//! - [`flights`]: one round over everything watched, with the fallback between services.
//! - [`thin`]: which sightings say something new (pure).
//! - [`store`]: the `geo` schema.
//! - [`process`]: `heimdall collector`, the long-running process.
//! - [`routes`]: `/aois`, `/watches` and `/geo/...`.

pub mod adsb;
pub mod area;
pub mod flights;
pub mod process;
pub mod routes;
pub mod source;
pub mod store;
pub mod thin;

pub use adsb::Sighting;
pub use area::Area;
pub use flights::{Flights, Round};
pub use process::{CollectorError, HEARTBEAT_KEY, run_collector};
pub use routes::{CollectorState, router};
pub use source::{Endpoint, Query};
pub use store::IdType;
