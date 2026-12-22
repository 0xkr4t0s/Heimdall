//! Layer 3 of the Heimdall backend (docs/02 §5.1, cards W3.3 and W3.4): the collector process, flight
//! and ship tracking (GEO-001, GEO-002, NFR-010, ADR-0053, ADR-0063).
//!
//! The operator draws areas of interest and names aircraft and vessels to watch. The collector asks one
//! of three ADS-B services where the aircraft are, every `HEIMDALL_COLLECTOR__POLL_S` seconds, and
//! listens for the ships on a lasting connection to an AIS network. It keeps the positions as time
//! series: each of them for the retention period, one per sampling interval for good.
//!
//! - [`area`]: the polygon of an area, and the circle a service is asked for (pure).
//! - [`adsb`]: a service's answer, read into [`Sighting`]s (pure).
//! - [`source`]: the services: their URLs, rate limits and errors.
//! - [`flights`]: one round over everything watched, with the fallback between services.
//! - [`ais`]: what the AIS network says, read into [`ais::Report`]s (pure).
//! - [`ships`]: the connection to it: subscribing, reconnecting, storing.
//! - [`thin`]: which sightings say something new (pure).
//! - [`store`]: the `geo` schema; [`fleet`]: its vessels.
//! - [`near`]: the tracks in a box over a window, and which of them stayed near each other (GEO-030).
//! - [`process`]: `heimdall collector`, the long-running process.
//! - [`routes`]: `/aois`, `/watches` and `/geo/...`.

pub mod adsb;
pub mod ais;
pub mod area;
pub mod fleet;
pub mod flights;
pub mod near;
pub mod process;
pub mod routes;
pub mod ships;
pub mod source;
pub mod store;
pub mod thin;

pub use adsb::Sighting;
pub use area::Area;
pub use flights::{Flights, Round};
pub use process::{CollectorError, HEARTBEAT_KEY, run_collector};
pub use routes::{CollectorState, router};
pub use ships::{Pace, Ships};
pub use source::{Endpoint, Query};
pub use store::{IdType, Subject};
