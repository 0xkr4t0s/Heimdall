//! A tile miss without a worker that fetches tiles: the requester waits `map.tile_wait_s`, as the
//! Python API waited for an arq worker that never answered, and reports the time-out (the map
//! route's 504). The API itself makes no outbound request (docs/07, ADR-0030).
#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use heimdall_api::NoTileWorker;
use heimdall_maps::{TileRequestError, TileRequester};

#[tokio::test]
async fn geo003_a_miss_times_out_after_the_wait_without_a_worker() {
    let started = Instant::now();
    let got = NoTileWorker.request("osm", 3, 1, 2, Duration::from_millis(50)).await;
    assert_eq!(got, Err(TileRequestError::Timeout));
    assert!(started.elapsed() >= Duration::from_millis(50));
}
