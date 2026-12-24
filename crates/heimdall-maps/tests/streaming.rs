//! The map loaded as it is looked at (13 §8.2, ADR-0076): what the server that holds the map is asked
//! for, whatever place is wanted; what is kept; and the routes and the choice in Settings.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request};
use heimdall_core::config::Settings;
use heimdall_maps::cover::{Block, Moves, street_block};
use heimdall_maps::pmtiles::{Compression, Header, TileType, Writer, gzip_compress, tileid_to_zxy};
use heimdall_maps::pyjson::PyJson;
use heimdall_maps::streaming::{SATELLITE, install_world, installed, set_streaming, streaming};
use heimdall_maps::streets::{STREETS, Street, StreetCache, block_ids};
use heimdall_maps::{MapsState, TileRequestError, TileRequester, TileService, router};
use redis::aio::MultiplexedConnection;
use serde_json::{Value, json};
use tower::ServiceExt;

const ARCHIVE: &str = "http://map.example.org/planet.pmtiles";
/// The zoom-7 square around Berlin. Its tiles of zoom 12 and those of its decoys make the archive.
const AREA: Block = Block { z: 7, x: 68, y: 41 };
const MOVES: Moves = [(3, -2), (-4, 1), (5, 5)];
const Z: i64 = 12;
/// A covered source like the built-in satellite, without its pace.
const COVERED: &str = "covered";
const PICTURES: &str = r#"{"covered": {"url": "http://pictures.example.org/{z}/{y}/{x}.jpg", "cover": true,
    "rate": 100000, "burst": 100000}}"#;

fn body_of(z: i64, x: i64, y: i64) -> Vec<u8> {
    // Large and hard to pack, so that a block's bytes are far apart from the next one's.
    let mut seed = (x * 5003 + y) as u64;
    let noise: Vec<u8> = (0..600)
        .map(|_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 56) as u8
        })
        .collect();
    gzip_compress(&[format!("{z}/{x}/{y} ").into_bytes(), noise].concat())
}

fn archive() -> Vec<u8> {
    let mut writer = Writer::new(Vec::new()).unwrap();
    let mut ids: Vec<u64> =
        AREA.with_decoys(&MOVES).into_iter().flat_map(|square| block_ids(square, Z).unwrap()).collect();
    ids.sort_unstable();
    for id in ids {
        let (z, x, y) = tileid_to_zxy(id).unwrap();
        writer.write_tile(id, &body_of(i64::from(z), x as i64, y as i64)).unwrap();
    }
    let header = Header::for_writer(TileType::Mvt, Compression::Gzip);
    writer.finalize(header, &PyJson::Object(Vec::new())).unwrap().1
}

/// Serves ranges of the archive and notes them; picture tiles as JPEG.
async fn server() -> (common::Upstream, Arc<Mutex<Vec<String>>>) {
    server_failing(None).await
}

/// ... and refuses the one picture whose address holds `failing`.
async fn server_failing(failing: Option<String>) -> (common::Upstream, Arc<Mutex<Vec<String>>>) {
    let archive = archive();
    let ranges: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = ranges.clone();
    let up = common::upstream(Arc::new(move |url: &str, headers: &HeaderMap| {
        if failing.as_ref().is_some_and(|f| url.contains(f)) {
            return (500, Vec::new());
        }
        if url != ARCHIVE {
            return (200, [b"\xff\xd8\xff".to_vec(), url.as_bytes().to_vec()].concat());
        }
        let range = headers["range"].to_str().unwrap().to_owned();
        let (from, to) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
        let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
        log.lock().unwrap().push(range);
        (206, archive[from..(to + 1).min(archive.len())].to_vec())
    }))
    .await;
    (up, ranges)
}

fn settings(tmp: &Path, up: &common::Upstream, more: &[(&str, &str)]) -> Settings {
    let mut vars = vec![
        ("HEIMDALL_EVIDENCE_DIR".to_owned(), tmp.to_string_lossy().into_owned()),
        ("HEIMDALL_EGRESS__ROUTES".to_owned(), up.routes_env("vpn")),
        ("HEIMDALL_MAP__STREAM_URL".to_owned(), ARCHIVE.to_owned()),
        ("HEIMDALL_MAP__IMAGERY".to_owned(), PICTURES.to_owned()),
    ];
    vars.extend(more.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    Settings::from_vars(vars).unwrap()
}

async fn redis() -> MultiplexedConnection {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    redis::Client::open(url).unwrap().get_multiplexed_async_connection().await.expect("Redis for tests")
}

/// The moves as they are when point `i` of the four is the place (0: as they are).
fn seen_from(i: usize) -> Moves {
    let mut points = vec![(0, 0), MOVES[0], MOVES[1], MOVES[2]];
    let (x, y) = points.remove(i);
    [0, 1, 2].map(|k| (points[k].0 - x, points[k].1 - y))
}

/// A Heimdall that has drawn its decoys for the region of `square`.
fn draw(s: &Settings, square: (i64, i64), moves: Moves) {
    std::fs::create_dir_all(s.map_dir()).unwrap();
    let regions = json!([{"moves": moves, "squares": [square]}]);
    std::fs::write(s.map_dir().join("decoys.json"), regions.to_string()).unwrap();
}

/// What the server is asked, step by step, by a fresh Heimdall whose operator looks at `steps` around
/// point `i` of the four; and how each step ended.
async fn asked_for(
    source: &str,
    i: usize,
    steps: &[(i64, i64, i64)],
    failing: Option<String>,
) -> Vec<(BTreeMap<String, usize>, bool)> {
    let (up, ranges) = server_failing(failing).await;
    let tmp = tempfile::tempdir().unwrap();
    let s = settings(tmp.path(), &up, &[]);
    let by = [(0, 0), MOVES[0], MOVES[1], MOVES[2]][i];
    draw(&s, (AREA.x + by.0, AREA.y + by.1), seen_from(i));
    let service = TileService::new(s, redis().await);
    let mut asked = Vec::new();
    let mut before = 0;
    for (z, x, y) in steps {
        let tile = Block { z: *z, x: *x, y: *y }.moved(by);
        let came = service.get(source, tile.z, tile.x, tile.y).await.is_ok();
        let mut all = up.seen();
        if source == STREETS {
            all = ranges.lock().unwrap().clone();
        }
        let mut step = BTreeMap::new();
        for request in all.split_off(before) {
            *step.entry(request).or_default() += 1;
        }
        before += step.values().sum::<usize>();
        if source == STREETS {
            // Two blocks may read the same directory at once, or one after the other from memory.
            step.values_mut().for_each(|times| *times = 1);
        }
        asked.push((step, came));
    }
    asked
}

#[tokio::test]
async fn geo003_nfr009_a_journey_over_the_streets_asks_for_the_same_from_all_four_places() {
    // Across the corner of a zoom-10 block and back.
    let steps = [(Z, 2200, 1343), (Z, 2204, 1343), (Z, 2204, 1339), (Z, 2201, 1342)];
    let real = asked_for(STREETS, 0, &steps, None).await;
    assert!(real[..3].iter().all(|(asked, came)| *came && asked.len() >= 4), "{real:#?}");
    assert!(real[3].0.is_empty(), "nothing is asked for twice");
    for i in 1..4 {
        assert_eq!(asked_for(STREETS, i, &steps, None).await, real, "from point {i}");
    }
}

#[tokio::test]
async fn geo003_nfr009_a_journey_over_pictures_asks_for_the_same_from_all_four_places() {
    // In from zoom 7, with a neighbour in the next zoom-7 square, and along at zoom 12.
    let (x, y) = (2207, 1343);
    let mut steps: Vec<_> = (7..=12).map(|z| (z, x >> (12 - z), y >> (12 - z))).collect();
    steps.extend([(7, 69, 41), (9, 276, 167), (12, 2208, 1343), (12, 2216, 1343)]);
    let real = asked_for(COVERED, 0, &steps, None).await;
    assert_eq!(real[0].0.len(), 4, "one tile and three decoys");
    assert_eq!(real[5].0.len(), 256);
    assert!(real.iter().all(|(_, came)| *came));
    for i in 1..4 {
        assert_eq!(asked_for(COVERED, i, &steps, None).await, real, "from point {i}");
    }
}

#[tokio::test]
async fn nfr009_a_server_that_refuses_a_tile_does_not_learn_whether_it_was_wanted() {
    // The refused tile is in the block of the place for one of the four, in a decoy for the others.
    let failing = "/10/335/548.jpg".to_owned();
    let steps = [(10, 550, 335), (10, 551, 335), (11, 1100, 670)];
    let real = asked_for(COVERED, 0, &steps, Some(failing.clone())).await;
    let (refused, came) = &real[0];
    assert!(!came && refused.len() == 256);
    assert_eq!(refused.iter().filter(|(url, n)| url.contains(&failing) && **n == 3).count(), 1);
    assert!(real[2].1, "elsewhere all is well");
    for i in 1..4 {
        assert_eq!(asked_for(COVERED, i, &steps, Some(failing.clone())).await, real, "from point {i}");
    }
}

#[tokio::test]
async fn geo003_a_large_picture_is_the_whole_world() {
    let asked = asked_for(COVERED, 0, &[(3, 4, 2)], None).await;
    assert_eq!(asked[0].0.len(), 64);
}

#[tokio::test]
async fn geo003_street_areas_are_kept_with_their_tiles_unchanged_and_decoys_are_not() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    let s = settings(tmp.path(), &up, &[]);
    draw(&s, (AREA.x, AREA.y), MOVES);
    let service = TileService::new(s.clone(), redis().await);
    let tile = service.get(STREETS, Z, 2200, 1343).await.unwrap().unwrap();
    assert_eq!(tile.data, body_of(Z, 2200, 1343));
    let cache = StreetCache::of(&s);
    let block = street_block(Z, 2200, 1343);
    for (z, x, y) in block.tiles(Z) {
        let kept = cache.get(z, x, y, 60.0).unwrap();
        assert_eq!(kept, Street::Kept { data: Some(body_of(z, x, y)), stale: false });
    }
    for decoy in &block.with_decoys(&MOVES)[1..] {
        let (z, x, y) = decoy.tiles(Z).next().unwrap();
        assert_eq!(cache.get(z, x, y, 60.0).unwrap(), Street::Miss);
    }
    assert!(matches!(cache.get(Z, 2200, 1343, 0.0).unwrap(), Street::Kept { stale: true, .. }));
    assert!(service.get(STREETS, 6, 34, 20).await.is_err(), "the world map has these");
}

#[tokio::test]
async fn geo003_old_street_areas_make_room() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    // Room for one block (16 tiles, some 11 KB) and not for two.
    let s = settings(tmp.path(), &up, &[("HEIMDALL_MAP__STREET_CACHE_GB", "0.000015")]);
    draw(&s, (AREA.x, AREA.y), MOVES);
    let service = TileService::new(s.clone(), redis().await);
    for x in [2200, 2204] {
        service.get(STREETS, Z, x, 1343).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let cache = StreetCache::of(&s);
    assert_eq!(cache.get(Z, 2200, 1343, 60.0).unwrap(), Street::Miss);
    assert!(matches!(cache.get(Z, 2204, 1343, 60.0).unwrap(), Street::Kept { .. }));
}

#[tokio::test]
async fn nfr009_streaming_fails_closed_without_its_route_and_when_switched_off() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    let down = r#"{"vpn": {"proxy": "http://127.0.0.1:9"}}"#;
    let s = settings(tmp.path(), &up, &[("HEIMDALL_EGRESS__ROUTES", down)]);
    let service = TileService::new(s.clone(), redis().await);
    for source in [STREETS, COVERED] {
        let error = service.get(source, Z, 2200, 1343).await.unwrap_err();
        assert!(error.to_string().contains("down"), "{error}");
    }
    set_streaming(&s, false).unwrap();
    for source in [STREETS, SATELLITE] {
        assert!(service.get(source, Z, 2300, 1343).await.is_err());
    }
    assert!(!install_world(&s).await.unwrap());
    // A choice that can't be read asks for nothing.
    std::fs::write(s.map_dir().join("streaming.json"), "{").unwrap();
    assert!(!streaming(&s));
    assert!(up.seen().is_empty());
    assert!(!installed(&s));
}

#[tokio::test]
async fn geo003_an_installed_map_is_left_alone() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    let s = settings(tmp.path(), &up, &[]);
    std::fs::create_dir_all(s.map_dir()).unwrap();
    let basemap = s.map_dir().join("basemap.pmtiles");
    std::fs::write(&basemap, archive()).unwrap();
    assert!(install_world(&s).await.unwrap());
    assert_eq!(std::fs::read(&basemap).unwrap(), archive());
    assert!(up.seen().is_empty());
}

// ---------- routes ----------

struct Worker(TileService<MultiplexedConnection>);

#[async_trait]
impl TileRequester for Worker {
    async fn request(
        &self,
        source: &str,
        z: i64,
        x: i64,
        y: i64,
        _: Duration,
    ) -> Result<bool, TileRequestError> {
        match self.0.request(source, z, x, y).await {
            Ok(tile) => Ok(tile.is_some()),
            Err(e) => Err(TileRequestError::Adapter(e.adapter().unwrap().clone())),
        }
    }
}

async fn send(app: &Router, method: &str, path: &str, body: Option<Value>) -> (u16, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(method).uri(path);
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let res = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let (parts, body) = res.into_parts();
    (parts.status.as_u16(), parts.headers, axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec())
}

async fn until_there(app: &Router, path: &str) -> (HeaderMap, Vec<u8>) {
    for _ in 0..200 {
        let (status, headers, body) = send(app, "GET", path, None).await;
        if status == 200 {
            return (headers, body);
        }
        assert_eq!((status, headers["retry-after"].to_str().unwrap()), (202, "1"));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{path} did not come");
}

#[tokio::test]
async fn geo003_routes_say_an_area_is_on_its_way_and_then_serve_it() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    let s = settings(tmp.path(), &up, &[]);
    draw(&s, (AREA.x, AREA.y), MOVES);
    let worker = Worker(TileService::new(s.clone(), redis().await));
    let app =
        Router::new().nest("/api", router(MapsState { settings: Arc::new(s), tiles: Arc::new(worker) }));
    let json = |body: Vec<u8>| serde_json::from_slice::<Value>(&body).unwrap();

    let config = json(send(&app, "GET", "/api/map/config", None).await.2);
    assert_eq!(
        config["stream"],
        json!({"tiles": "/api/map/streets/{z}/{x}/{y}", "max_zoom": 15, "state": "installing", "detail": null})
    );
    let names: Vec<&str> =
        config["imagery"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, [COVERED, SATELLITE]);
    assert!(config["imagery"].as_array().unwrap().iter().all(|i| i["covered"] == true));

    let (headers, body) = until_there(&app, "/api/map/streets/12/2200/1343").await;
    assert_eq!(headers["content-encoding"], "gzip");
    assert_eq!(headers["content-type"], "application/x-protobuf");
    assert_eq!(body, body_of(Z, 2200, 1343));
    let (headers, _) = until_there(&app, "/api/map/tiles/covered/12/2200/1343").await;
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(send(&app, "GET", "/api/map/streets/16/0/0", None).await.0, 422);

    assert_eq!(send(&app, "PUT", "/api/map/streaming", Some(json!({"on": "no"}))).await.0, 422);
    let (status, _, body) = send(&app, "PUT", "/api/map/streaming", Some(json!({"on": false}))).await;
    assert_eq!((status, json(body)), (200, json!({"on": false, "state": "off", "detail": null})));
    let config = json(send(&app, "GET", "/api/map/config", None).await.2);
    assert_eq!(config["imagery"].as_array().unwrap().len(), 1, "the operator's own source stays");
    assert_eq!((config.get("stream"), &config["attribution"]), (None, &json!("")));
    assert_eq!(send(&app, "GET", "/api/map/streets/12/2200/1343", None).await.0, 404);
    assert_eq!(send(&app, "GET", "/api/map/tiles/satellite/12/2200/1343", None).await.0, 404);
}

/// `HEIMDALL_TEST_LIVE_ROUTES` names the routes (the `vpn` one is used), e.g. a proxy to go through.
#[tokio::test]
#[ignore = "live: build.protomaps.com"]
async fn live_streets_of_berlin() {
    let tmp = tempfile::tempdir().unwrap();
    let routes = std::env::var("HEIMDALL_TEST_LIVE_ROUTES")
        .unwrap_or_else(|_| r#"{"vpn": {"proxy": null}}"#.to_owned());
    let vars = [
        ("HEIMDALL_EVIDENCE_DIR", tmp.path().to_string_lossy().into_owned()),
        ("HEIMDALL_EGRESS__ROUTES", routes),
    ];
    let s = Settings::from_vars(vars).unwrap();
    let service = TileService::new(s.clone(), redis().await);
    for (source, z, x, y) in [(STREETS, 9, 275, 167), (STREETS, 14, 8802, 5374), (SATELLITE, 14, 8802, 5374)]
    {
        let begun = std::time::Instant::now();
        let tile = service.get(source, z, x, y).await.unwrap().unwrap();
        println!("{source} z{z}: {} bytes after {:.1?}", tile.data.len(), begun.elapsed());
        assert!(tile.data.len() > 1000);
    }
}
