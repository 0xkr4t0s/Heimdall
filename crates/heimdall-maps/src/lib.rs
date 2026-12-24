//! The map (13 §8, MG.4) in Rust (card R17, ADR-0043): the local Protomaps basemap, its label fonts
//! and sprites, and the imagery tile cache. It replaces `backend/heimdall/maps/` and
//! `api/routes/mapping.py`.
//!
//! - [`pmtiles`]: PMTiles v3 read and written as the `pmtiles` Python package does, byte for byte.
//! - [`extract`]: cut an extract out of a remote archive over range requests.
//! - [`basemap`]: `heimdall map fetch-basemap` (build list, extract, fonts and sprites, manifest),
//!   the files under `map_dir` and what the API reads of them.
//! - [`tiles`]: the imagery tile cache on disk and the worker's tile service, which fetches through
//!   egress under each source's rate limit.
//! - [`cover`], `decoys`, [`streets`], [`streaming`]: the map loaded as it is looked at (13 §8.2,
//!   ADR-0076): which area and decoys stand in for a tile, the street areas on disk, the operator's choice and
//!   the world map that installs itself.
//! - [`routes`]: `router()` with the map routes; on a cache miss it asks a [`TileRequester`]
//!   (the worker) and never calls out itself.
//!
//! Every download goes through `heimdall-egress` on the configured route and fails closed when the
//! route is down.

pub mod basemap;
pub mod cover;
mod decoys;
pub mod extract;
mod flights;
pub mod pmtiles;
pub mod pyfmt;
pub mod pyjson;
pub mod pystr;
pub mod routes;
pub mod streaming;
pub mod streets;
pub mod tiles;
pub mod urljoin;

use heimdall_core::errors::AdapterError;

pub use basemap::{
    BasemapInfo, FetchOptions, MapPaths, basemap_info, fetch_basemap, fetch_basemap_with_client,
};
pub use extract::{ExtractOptions, ExtractPlan, ExtractStats, RangeReader, extract, plan};
pub use routes::{MapsState, TileRequestError, TileRequester, router};
pub use tiles::{Tile, TileCache, TileService};

/// What can go wrong in this crate, by the Python exception it stands for.
#[derive(Debug, thiserror::Error)]
pub enum MapError {
    /// `ExtractError`: the archive or the server can't give the extract.
    #[error("{0}")]
    Extract(String),
    /// An `AdapterError` (`SourceUnavailable`, `InvalidInput`, `NotConfigured`, `RateLimited`,
    /// `Timeout`).
    #[error("{0}")]
    Adapter(#[from] AdapterError),
    /// A damaged archive read by `pmtiles` (Python raises its own exception, not `ExtractError`).
    #[error("{0}")]
    Format(#[from] pmtiles::FormatError),
    /// `ValueError`, e.g. an unsafe font stack name.
    #[error("{0}")]
    Value(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// Anything else Python would raise (a Redis error, `TypeError` on a build list that isn't a
    /// list, a `RecursionError`).
    #[error("{0}")]
    Other(String),
}

impl MapError {
    /// The adapter error inside, if this is one.
    pub fn adapter(&self) -> Option<&AdapterError> {
        match self {
            MapError::Adapter(e) => Some(e),
            _ => None,
        }
    }
}
