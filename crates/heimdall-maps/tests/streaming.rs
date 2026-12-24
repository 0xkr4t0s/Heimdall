//! The map loaded as it is looked at (13 §8.2, ADR-0076): what the server that holds the map is asked
//! for, whatever place is wanted; what is kept; and the routes and the choice in Settings.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request};
use heimdall_core::config::Settings;
use heimdall_maps::cover::{Block, picture_block, street_block};
use heimdall_maps::pmtiles::{Compression, Header, TileType, Writer, gzip_compress, tileid_to_zxy};
use heimdall_maps::pyjson::PyJson;
use heimdall_maps::streaming::{SATELLITE, install_world, installed, set_streaming, streaming};
use heimdall_maps::streets::{STREETS, Street, StreetCache, block_ids};
use heimdall_maps::{MapsState, TileRequestError, TileRequester, TileService, router};
use redis::aio::MultiplexedConnection;
use serde_json::{Value, json};
use tower::ServiceExt;

const ARCHIVE: &str = "http://map.example.org/planet.pmtiles";
/// The zoom-7 square around Berlin; its tiles of zoom 12 make the archive.
const AREA: Block = Block { z: 7, x: 68, y: 41 };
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
    for id in block_ids(AREA, Z).unwrap() {
        let (z, x, y) = tileid_to_zxy(id).unwrap();
        writer.write_tile(id, &body_of(i64::from(z), x as i64, y as i64)).unwrap();
    }
    let header = Header::for_writer(TileType::Mvt, Compression::Gzip);
    writer.finalize(header, &PyJson::Object(Vec::new())).unwrap().1
}

/// Serves ranges of the archive and notes them; picture tiles as JPEG.
async fn server() -> (common::Upstream, Arc<Mutex<Vec<String>>>) {
    let archive = archive();
    let ranges: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = ranges.clone();
    let up = common::upstream(Arc::new(move |url: &str, headers: &HeaderMap| {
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

/// What a fresh Heimdall asks for when one tile is wanted, in no order.
async fn asked_for(source: &str, z: i64, x: i64, y: i64) -> BTreeSet<String> {
    let (up, ranges) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    let service = TileService::new(settings(tmp.path(), &up, &[]), redis().await);
    // `get` answers as soon as the wanted tile is there; a second join waits for the rest.
    service.get(source, z, x, y).await.unwrap().unwrap();
    let mut last = usize::MAX;
    loop {
        let now = up.seen().len();
        if now == last {
            break;
        }
        last = now;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let mut asked: BTreeSet<String> = up.seen().into_iter().collect();
    asked.extend(ranges.lock().unwrap().iter().cloned());
    asked
}

#[tokio::test]
async fn geo003_the_server_is_asked_for_the_same_whichever_of_four_places_is_wanted() {
    let berlin = street_block(Z, 2200, 1343);
    let mut answers = Vec::new();
    for block in berlin.group() {
        // Another tile of the block each time, too.
        let (z, x, y) = block.tiles(Z).nth(answers.len() * 3).unwrap();
        answers.push(asked_for(STREETS, z, x, y).await);
    }
    assert_eq!(answers.len(), 4);
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:#?}");
    assert!(answers[0].iter().filter(|a| a.starts_with("bytes=")).count() >= 5, "{answers:#?}");
}

#[tokio::test]
async fn geo003_the_satellite_server_is_asked_for_the_same_too() {
    let here = picture_block(12, 2200, 1343);
    let mut answers = Vec::new();
    for block in here.group() {
        let (z, x, y) = block.tiles(12).nth(answers.len() * 5).unwrap();
        answers.push(asked_for(COVERED, z, x, y).await);
    }
    assert_eq!(answers[0].len(), 256);
    assert!(answers.iter().all(|a| *a == answers[0]));
}

#[tokio::test]
async fn geo003_street_areas_are_kept_with_their_tiles_unchanged() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    let s = settings(tmp.path(), &up, &[]);
    let service = TileService::new(s.clone(), redis().await);
    let tile = service.get(STREETS, Z, 2200, 1343).await.unwrap().unwrap();
    assert_eq!(tile.data, body_of(Z, 2200, 1343));
    let cache = StreetCache::of(&s);
    let block = street_block(Z, 2200, 1343);
    for other in block.group() {
        for (z, x, y) in other.tiles(Z) {
            let kept = loop {
                match cache.get(z, x, y, 60.0).unwrap() {
                    Street::Miss => tokio::time::sleep(Duration::from_millis(20)).await,
                    kept => break kept,
                }
            };
            assert_eq!(kept, Street::Kept { data: Some(body_of(z, x, y)), stale: false });
        }
    }
    let requests = up.seen().len();
    service.get(STREETS, Z, 2201, 1343).await.unwrap().unwrap();
    assert_eq!(up.seen().len(), requests, "nothing is asked for twice");
    assert!(matches!(cache.get(Z, 2200, 1343, 0.0).unwrap(), Street::Kept { stale: true, .. }));
}

#[tokio::test]
async fn geo003_old_street_areas_make_room_as_whole_groups() {
    let (up, _) = server().await;
    let tmp = tempfile::tempdir().unwrap();
    // Room for one group (4 blocks of 16 tiles, some 45 KB) and not for two.
    let s = settings(tmp.path(), &up, &[("HEIMDALL_MAP__STREET_CACHE_GB", "0.00006")]);
    let service = TileService::new(s.clone(), redis().await);
    let first = Block { z: 10, x: AREA.x * 8, y: AREA.y * 8 };
    let second = Block { x: first.x + 1, ..first };
    for block in [first, second] {
        let (z, x, y) = block.tiles(Z).next().unwrap();
        service.get(STREETS, z, x, y).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let cache = StreetCache::of(&s);
    let there = |b: Block| {
        let (z, x, y) = b.tiles(Z).next().unwrap();
        cache.get(z, x, y, 60.0).unwrap() != Street::Miss
    };
    assert!(first.group().into_iter().all(|b| !there(b)));
    assert!(second.group().into_iter().all(there));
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
