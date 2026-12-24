//! The Python tests of the map (MG.4, GEO-003 part), redone: `backend/tests/unit/test_maps.py` and
//! the parts of `backend/tests/integration/test_map.py` that are this crate's (routes, the worker's
//! tile service). No network: upstream servers are a loopback stand-in behind the route's proxy.
//! The tile service tests need Redis (`HEIMDALL_TEST_REDIS_URL`, default
//! `redis://127.0.0.1:56379/0`).
//!
//! Left to other cards: sign-in on the map routes is `heimdall-api`'s layer (R21); the queue that
//! carries the API's tile request to the worker comes with `heimdall-jobs` (R18).
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_core::ErrorClass;
use heimdall_core::config::{ImagerySource, Settings, TileEncoding};
use heimdall_imaging::tilemath::{BBox, lonlat_to_tile, tile_bounds, tile_count, tiles_in_bbox, valid_tile};
use heimdall_maps::basemap::{FetchOptions, HttpRangeReader, MapPaths, basemap_info, fetch_basemap};
use heimdall_maps::extract::{ExtractOptions, RangeReader, extract, plan};
use heimdall_maps::pmtiles::{tileid_to_zxy, zxy_to_tileid};
use heimdall_maps::tiles::{Cached, TileCache, TileService, check_source, sniff_image, tile_url};
use heimdall_maps::{MapError, MapsState, TileRequestError, TileRequester, router};
use redis::AsyncCommands;
use redis::aio::MultiplexedConnection;
use serde_json::Value;
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\rIDATx\x9cc\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\x00\x00\x00\x00IEND\xaeB`\x82";
const BERLIN: BBox = BBox { west: 13.3, south: 52.45, east: 13.5, north: 52.55 };

fn jpeg() -> Vec<u8> {
    [b"\xff\xd8\xff\xe0".as_slice(), &[0u8; 64]].concat()
}

// ---------- tile maths ----------

#[test]
fn geo003_lonlat_to_tile_known_values() {
    assert_eq!(lonlat_to_tile(0.0, 0.0, 0), (0, 0));
    assert_eq!(lonlat_to_tile(13.4, 52.52, 10), (550, 335)); // Berlin
    assert_eq!(lonlat_to_tile(-180.0, 85.06, 3), (0, 0));
    assert_eq!(lonlat_to_tile(180.0, -85.06, 3), (7, 7)); // clamped into the square
}

#[test]
fn geo003_tile_bounds_round_trip() {
    let b = tile_bounds(10, 550, 335);
    assert!(b.west <= 13.4 && 13.4 <= b.east && b.south <= 52.52 && 52.52 <= b.north);
    assert!((tile_bounds(0, 0, 0).north - 85.0511).abs() < 1e-3);
}

#[test]
fn geo003_tiles_in_bbox_and_antimeridian() {
    assert_eq!(tile_count(&BERLIN, 10), tiles_in_bbox(&BERLIN, 10).count() as u64);
    let fiji = BBox { west: 177.0, south: -19.0, east: -178.0, north: -16.0 };
    let xs: std::collections::HashSet<u64> = tiles_in_bbox(&fiji, 6).map(|(x, _)| x).collect();
    assert!(xs.contains(&0) && xs.contains(&63) && !xs.contains(&32));
}

#[test]
fn geo003_bbox_parse_rejects_nonsense() {
    assert_eq!(BBox::parse("13.3,52.45,13.5,52.55").ok(), Some(BERLIN));
    for bad in ["1,2,3", "a,b,c,d", "0,10,1,5", "0,0,200,1"] {
        assert!(BBox::parse(bad).unwrap_err().0.contains("bbox"), "{bad}");
    }
}

#[test]
fn geo003_valid_tile() {
    assert!(valid_tile(3, 7, 7) && !valid_tile(3, 8, 0) && !valid_tile(-1, 0, 0) && !valid_tile(25, 0, 0));
}

// ---------- PMTiles extracts ----------

struct MemoryReader {
    data: Vec<u8>,
    calls: Mutex<Vec<(u64, u64)>>,
}

impl MemoryReader {
    fn new(data: Vec<u8>) -> Self {
        Self { data, calls: Mutex::default() }
    }
}

#[async_trait]
impl RangeReader for MemoryReader {
    async fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>, MapError> {
        self.calls.lock().unwrap().push((offset, length));
        let start = (offset as usize).min(self.data.len());
        let end = (offset.saturating_add(length) as usize).min(self.data.len());
        Ok(self.data[start..end].to_vec())
    }
}

fn read_all(path: &Path) -> std::collections::BTreeMap<(u32, u64, u64), Vec<u8>> {
    use heimdall_maps::pmtiles::{deserialize_directory, deserialize_header};
    let data = std::fs::read(path).unwrap();
    let h = deserialize_header(&data).unwrap();
    let mut out = std::collections::BTreeMap::new();
    let mut dirs = vec![(h.root_offset, h.root_length)];
    while let Some((off, len)) = dirs.pop() {
        for e in deserialize_directory(&data[off as usize..(off + len) as usize]).unwrap() {
            if e.run_length == 0 {
                dirs.push((h.leaf_directory_offset + e.offset, e.length));
            } else {
                for t in e.tile_id..e.tile_id + e.run_length {
                    let start = (h.tile_data_offset + e.offset) as usize;
                    out.insert(tileid_to_zxy(t).unwrap(), data[start..start + e.length as usize].to_vec());
                }
            }
        }
    }
    out
}

fn no_progress() -> impl Fn(&str) + Send + Sync {
    |_: &str| {}
}

#[tokio::test]
async fn geo003_extract_world_plus_bbox() {
    let source = common::big_archive();
    let h = heimdall_maps::pmtiles::deserialize_header(&source).unwrap();
    assert!(h.leaf_directory_length > 0, "the test exercises leaf directories");
    let reader = MemoryReader::new(source);
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("basemap.pmtiles");
    let opts = ExtractOptions {
        world_zoom: 4,
        bbox: Some(BERLIN),
        max_zoom: 9,
        max_tiles: 100_000,
        extra_metadata: None,
    };
    let stats = extract(&reader, &out, &opts, &no_progress()).await.unwrap();
    let got = read_all(&out);
    let mut want: std::collections::BTreeSet<(u32, u64, u64)> =
        (0..zxy_to_tileid(5, 0, 0).unwrap()).map(|t| tileid_to_zxy(t).unwrap()).collect();
    for z in 5..=9 {
        want.extend(tiles_in_bbox(&BERLIN, z).map(|(x, y)| (z, x, y)));
    }
    assert_eq!(got.keys().copied().collect::<std::collections::BTreeSet<_>>(), want);
    for ((z, x, y), data) in &got {
        assert_eq!(
            *data,
            common::tile_bytes(zxy_to_tileid(*z, *x, *y).unwrap()),
            "bytes copied as they were"
        );
    }
    assert_eq!(stats.tiles, want.len() as u64);
    assert_eq!(stats.bytes, std::fs::metadata(&out).unwrap().len());
    let h = stats.header.unwrap();
    assert_eq!((h.min_zoom, h.max_zoom), (0, 9));
    assert_eq!(h.center_zoom, 9);
    assert!((f64::from(h.center_lon_e7) / 1e7 - 13.4).abs() < 0.01);
    // far fewer requests than tiles: directories once, tile data in merged spans
    assert!(reader.calls.lock().unwrap().len() < 40);
}

#[tokio::test]
async fn geo003_extract_world_only_clamps_to_source_zoom() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("w.pmtiles");
    let opts =
        ExtractOptions { world_zoom: 3, bbox: None, max_zoom: 15, max_tiles: 1000, extra_metadata: None };
    extract(&MemoryReader::new(common::big_archive()), &out, &opts, &no_progress()).await.unwrap();
    let zooms: std::collections::BTreeSet<u32> = read_all(&out).keys().map(|k| k.0).collect();
    assert_eq!(zooms, [0, 1, 2, 3].into());
}

#[test]
fn geo003_plan_refuses_too_many_tiles() {
    let europe = BBox { west: -10.0, south: 35.0, east: 30.0, north: 60.0 };
    let err = plan(6, Some(europe), 15, 15, 100_000).unwrap_err();
    assert!(err.to_string().contains("limit"), "{err}");
    assert_eq!(plan(6, Some(BERLIN), 20, 15, 1_000_000).unwrap().max_zoom, 15); // clamped to the source
}

#[tokio::test]
async fn geo003_extract_rejects_non_pmtiles() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("o");
    let junk = [b"<html>".as_slice(), &[b'x'; 200]].concat();
    let opts = ExtractOptions { world_zoom: 2, bbox: None, max_zoom: 2, max_tiles: 99, extra_metadata: None };
    let err = extract(&MemoryReader::new(junk), &out, &opts, &no_progress()).await.unwrap_err();
    assert!(matches!(&err, MapError::Extract(m) if m.contains("PMTiles")), "{err}");
    assert!(!out.exists());
}

// ---------- HTTP: range reader, build list, fetch-basemap ----------

fn settings(vars: &[(&str, String)]) -> Settings {
    Settings::from_vars(vars.iter().map(|(k, v)| (k.to_string(), v.clone()))).unwrap()
}

fn client_via(up: &common::Upstream) -> reqwest::Client {
    let s = settings(&[("HEIMDALL_EGRESS__ROUTES", up.routes_env("vpn"))]);
    let route = heimdall_egress::route_for(&s, "vpn").unwrap();
    heimdall_egress::build_http_client(&route, &heimdall_egress::HttpClientOptions::default()).unwrap()
}

#[tokio::test]
async fn geo003_http_range_reader_requires_range_support() {
    let up = common::upstream(Arc::new(|_, _| (200, b"PMTiles whole file".to_vec()))).await;
    let err = HttpRangeReader::new(client_via(&up), "http://b.example.org/x.pmtiles")
        .read(0, 127)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("ignores range"), "{err}");
}

#[tokio::test]
async fn geo003_latest_build_picks_newest_key() {
    let body = br#"[{"key": "20261215.pmtiles", "version": "4.13.0"}, {"key": "20261217.pmtiles", "version": "4.13.1"},
        {"key": "20261216.pmtiles"}, {"key": "../../etc/passwd"}]"#;
    let up = common::upstream(Arc::new(move |_, _| (200, body.to_vec()))).await;
    let got = heimdall_maps::basemap::latest_build(&client_via(&up), "http://meta.example.org/builds.json")
        .await
        .unwrap();
    assert_eq!(got, "20261217.pmtiles");
}

#[tokio::test]
async fn geo003_retries_server_errors_then_gives_up() {
    let up = common::upstream(Arc::new(|_, _| (502, Vec::new()))).await;
    let err = heimdall_maps::basemap::get_with_delay(
        &client_via(&up),
        "http://x.example.org/a",
        &[],
        Duration::from_millis(5),
    )
    .await
    .unwrap_err();
    assert_eq!(err.adapter().map(|e| e.class), Some(ErrorClass::SourceUnavailable));
    assert_eq!(err.to_string(), "http://x.example.org/a: HTTP 502");
    assert_eq!(up.seen().len(), 4);
}

fn map_settings(tmp: &Path, routes: String) -> Settings {
    settings(&[
        ("HEIMDALL_EVIDENCE_DIR", tmp.join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_MAP__BUILDS_URL", "http://meta.example.org/builds.json".into()),
        ("HEIMDALL_MAP__BUILD_BASE_URL", "http://build.example.org/".into()),
        ("HEIMDALL_MAP__ASSETS_URL", "http://assets.example.org/main".into()),
        ("HEIMDALL_MAP__FONTSTACKS", r#"["Noto Sans Regular"]"#.into()),
        ("HEIMDALL_EGRESS__ROUTES", routes),
    ])
}

#[tokio::test]
async fn geo003_fetch_basemap_end_to_end() {
    let archive = Arc::new(common::big_archive());
    let up = common::upstream(Arc::new(move |url: &str, headers: &axum::http::HeaderMap| {
        if url == "http://meta.example.org/builds.json" {
            return (200, br#"[{"key": "20261217.pmtiles"}]"#.to_vec());
        }
        if url.ends_with("/fonts/Noto%20Sans%20Regular/0-255.pbf") {
            return (200, b"glyphs".to_vec());
        }
        if url.contains("/fonts/") {
            return (404, Vec::new());
        }
        if url.ends_with("/sprites/v4/dark.json") {
            return (200, br#"{"icon": {"x": 0}}"#.to_vec());
        }
        if url.contains("/sprites/") {
            return (if url.contains("light") { 404 } else { 200 }, PNG.to_vec());
        }
        let r = headers.get("range").unwrap().to_str().unwrap().trim_start_matches("bytes=").to_owned();
        let (a, b) = r.split_once('-').unwrap();
        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
        (206, archive[a..(b + 1).min(archive.len())].to_vec())
    }))
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let s = map_settings(tmp.path(), up.routes_env("vpn"));
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = said.clone();
    let opts = FetchOptions {
        bbox: Some(BERLIN),
        world_zoom: Some(3),
        max_zoom: Some(8),
        ..FetchOptions::default()
    };
    let manifest =
        fetch_basemap(&s, &opts, &move |m: &str| log.lock().unwrap().push(m.to_owned())).await.unwrap();
    let paths = MapPaths::of(&s);
    assert_eq!(paths.root, tmp.path().join("evidence").join("map"));
    let m: Value = serde_json::from_str(&manifest.dumps(None)).unwrap();
    assert_eq!(m["build"], "20261217.pmtiles");
    assert_eq!(m["source"], "http://build.example.org/20261217.pmtiles");
    assert_eq!(m["bbox"], serde_json::json!([13.3, 52.45, 13.5, 52.55]));
    assert_eq!(m["max_zoom"], 8);
    assert_eq!(m["assets"], serde_json::json!({"fonts": ["Noto Sans Regular"], "sprites": ["dark"]}));
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(paths.manifest()).unwrap()).unwrap();
    assert_eq!(on_disk["sha256"], m["sha256"]);
    assert_eq!(std::fs::read(paths.fonts().join("Noto Sans Regular").join("0-255.pbf")).unwrap(), b"glyphs");
    assert!(said.lock().unwrap().iter().any(|m| m.contains("newest Protomaps build")));

    let info = basemap_info(&paths).unwrap().unwrap();
    assert_eq!((info.min_zoom, info.max_zoom), (0, 8));
    assert!(info.fonts);
    assert_eq!(info.sprites, ["dark"]);
    assert!(paths.glyph("Noto Sans Regular,Arial Unicode MS", "0-255").is_some());
    assert!(paths.sprite("dark", false, "json").is_some() && paths.sprite("dark", true, "png").is_some());
}

#[tokio::test]
async fn geo003_fetch_basemap_refuses_internal_url() {
    let up = common::upstream(Arc::new(|_, _| (500, Vec::new()))).await;
    let tmp = tempfile::tempdir().unwrap();
    let s = map_settings(tmp.path(), up.routes_env("vpn"));
    let opts =
        FetchOptions { url: Some("http://minio:9000/planet.pmtiles".into()), ..FetchOptions::default() };
    let err = fetch_basemap(&s, &opts, &no_progress()).await.unwrap_err();
    assert_eq!(err.adapter().map(|e| e.class), Some(ErrorClass::InvalidInput), "{err}");
    assert!(up.seen().is_empty());
}

#[tokio::test]
async fn nfr009_fetch_basemap_fails_closed_when_route_down() {
    let tmp = tempfile::tempdir().unwrap();
    let s = map_settings(tmp.path(), r#"{"vpn":{"proxy":"http://127.0.0.1:9"}}"#.into());
    let err = fetch_basemap(&s, &FetchOptions::default(), &no_progress()).await.unwrap_err();
    assert_eq!(err.adapter().map(|e| e.class), Some(ErrorClass::SourceUnavailable));
    assert!(err.to_string().contains("down"), "{err}");
}

#[test]
fn geo003_basemap_info_none_without_file() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(basemap_info(&MapPaths::new(tmp.path())), Ok(None));
    std::fs::write(tmp.path().join("basemap.pmtiles"), b"not pmtiles at all".repeat(10)).unwrap();
    assert_eq!(basemap_info(&MapPaths::new(tmp.path())), Ok(None));
}

#[test]
fn geo003_asset_paths_refuse_traversal() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = MapPaths::new(tmp.path());
    std::fs::create_dir_all(tmp.path().join("assets/fonts/A")).unwrap();
    std::fs::write(tmp.path().join("assets/fonts/A/0-255.pbf"), b"g").unwrap();
    std::fs::write(tmp.path().join("secret.pbf"), b"s").unwrap();
    assert!(paths.glyph("A", "0-255").is_some());
    assert!(paths.glyph("../..", "0-255").is_none());
    assert!(paths.glyph("A", "../../secret").is_none());
    assert!(paths.glyph("A", "1-256").is_none()); // not a 256-aligned range
    assert!(paths.sprite("../x", false, "json").is_none());
    assert!(paths.sprite("dark", false, "svg").is_none());
}

// ---------- imagery cache ----------

#[test]
fn geo003_sniff_image() {
    assert_eq!(sniff_image(PNG), Some("image/png"));
    assert_eq!(sniff_image(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
    assert_eq!(sniff_image(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Some("image/webp"));
    assert_eq!(sniff_image(b"<html>"), None);
}

#[test]
fn geo003_tile_cache_put_get_absent_and_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = TileCache::new(tmp.path());
    assert_eq!(cache.get("sat", 3, 1, 2, 60.0).unwrap(), Cached::Miss);
    cache.put("sat", 3, 1, 2, PNG).unwrap();
    match cache.get("sat", 3, 1, 2, 60.0).unwrap() {
        Cached::Tile(t) => assert!(t.data == PNG && t.mime == "image/png"),
        other => panic!("{other:?}"),
    }
    let file = std::fs::File::options().append(true).open(tmp.path().join("sat/3/1/2")).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(120)).unwrap();
    assert_eq!(cache.get("sat", 3, 1, 2, 60.0).unwrap(), Cached::Miss); // stale: fetch again
    cache.put_absent("sat", 3, 1, 2).unwrap();
    assert_eq!(cache.get("sat", 3, 1, 2, 60.0).unwrap(), Cached::Absent);
    let bad = cache.get("../etc", 3, 1, 2, 60.0).unwrap_err();
    assert_eq!(bad.adapter().map(|e| e.class), Some(ErrorClass::InvalidInput));
    let bad = cache.put("sat", 3, 9, 2, PNG).unwrap_err();
    assert_eq!(bad.adapter().map(|e| e.class), Some(ErrorClass::InvalidInput));
}

fn source(url: &str) -> ImagerySource {
    serde_json::from_value(serde_json::json!({ "url": url })).unwrap()
}

#[test]
fn geo003_imagery_source_checks() {
    let good = source("https://t.example.org/{z}/{y}/{x}.jpg");
    check_source("sat", &good).unwrap();
    assert_eq!(tile_url(&good, 5, 3, 7), "https://t.example.org/5/7/3.jpg");
    assert_eq!(check_source("Sat Bad", &good).unwrap_err().class, ErrorClass::NotConfigured);
    let no_y = source("https://t.example.org/{z}/{x}.jpg");
    assert_eq!(check_source("sat", &no_y).unwrap_err().class, ErrorClass::NotConfigured);
}

#[test]
fn geo003_imagery_from_env() {
    let s = settings(&[(
        "HEIMDALL_MAP__IMAGERY",
        r#"{"sat": {"url": "https://t.example.org/{z}/{x}/{y}", "max_zoom": 18}}"#.into(),
    )]);
    assert_eq!(s.map.imagery["sat"].max_zoom, 18);
    assert_eq!(s.map.imagery["sat"].route, "vpn");
    assert_eq!(s.map_dir(), s.evidence_dir.join("map"));
}

// ---------- routes ----------

const IMAGERY: &str = r#"{"terrain": {"url": "http://dem.example.org/{z}/{x}/{y}.png", "route": "direct", "max_zoom": 15,
    "encoding": "terrarium"},
    "sat": {"url": "http://tiles.example.org/{z}/{y}/{x}.jpg", "route": "direct", "max_zoom": 18,
    "title": "Satellite", "attribution": "Example imagery", "rate": 100, "burst": 100}}"#;

struct FakeTiles {
    cache: TileCache,
    outcome: Mutex<&'static str>,
    calls: Mutex<Vec<(String, i64, i64, i64)>>,
}

#[async_trait]
impl TileRequester for FakeTiles {
    async fn request(
        &self,
        source: &str,
        z: i64,
        x: i64,
        y: i64,
        _: Duration,
    ) -> Result<bool, TileRequestError> {
        self.calls.lock().unwrap().push((source.to_owned(), z, x, y));
        match *self.outcome.lock().unwrap() {
            "ok" => {
                self.cache.put(source, z, x, y, &jpeg()).unwrap();
                Ok(true)
            }
            "absent" => {
                self.cache.put_absent(source, z, x, y).unwrap();
                Ok(false)
            }
            "timeout" => Err(TileRequestError::Timeout),
            _ => Err(TileRequestError::Adapter(heimdall_core::AdapterError::source_unavailable(
                "imagery sat: HTTP 502",
            ))),
        }
    }
}

fn app(tmp: &Path, routes: &str) -> (Router, Arc<FakeTiles>, Settings) {
    let s = settings(&[
        ("HEIMDALL_EVIDENCE_DIR", tmp.join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_EGRESS__ROUTES", routes.to_owned()),
        ("HEIMDALL_MAP__IMAGERY", IMAGERY.to_owned()),
        // The streamed map has its own tests (streaming.rs).
        ("HEIMDALL_MAP__STREAM", "false".to_owned()),
    ]);
    let tiles = Arc::new(FakeTiles {
        cache: TileCache::new(s.map_dir().join("tiles")),
        outcome: Mutex::new("ok"),
        calls: Mutex::default(),
    });
    let app = Router::new()
        .nest("/api", router(MapsState { settings: Arc::new(s.clone()), tiles: tiles.clone() }))
        .fallback(heimdall_http::fallback::fallback);
    (app, tiles, s)
}

async fn get(app: &Router, path: &str, range: Option<&str>) -> (u16, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().uri(path);
    if let Some(r) = range {
        req = req.header("Range", r);
    }
    let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    (status, headers, axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec())
}

#[tokio::test]
async fn geo003_config_without_basemap() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, _, _) = app(tmp.path(), r#"{"direct": {}}"#);
    let (_, _, body) = get(&app, "/api/map/config", None).await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["basemap"], Value::Null);
    assert_eq!(
        body["imagery"],
        serde_json::json!([{"name": "sat", "title": "Satellite", "attribution": "Example imagery", "min_zoom": 0,
            "max_zoom": 18, "tiles": "/api/map/tiles/sat/{z}/{x}/{y}"}])
    );
    let (status, _, body) = get(&app, "/api/map/basemap.pmtiles", None).await;
    assert_eq!(status, 404);
    assert!(String::from_utf8_lossy(&body).contains("fetch-basemap"));
}

#[tokio::test]
async fn geo003_basemap_with_range_requests_and_assets() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, _, s) = app(tmp.path(), r#"{"direct": {}}"#);
    let paths = MapPaths::of(&s);
    std::fs::create_dir_all(paths.fonts().join("Noto Sans Regular")).unwrap();
    std::fs::write(paths.basemap(), common::big_archive()).unwrap();
    std::fs::write(paths.fonts().join("Noto Sans Regular/0-255.pbf"), b"glyphs").unwrap();
    std::fs::create_dir_all(paths.sprites()).unwrap();
    std::fs::write(paths.sprites().join("dark.json"), br#"{"a": {}}"#).unwrap();
    std::fs::write(paths.sprites().join("dark@2x.png"), PNG).unwrap();

    let (_, _, cfg) = get(&app, "/api/map/config", None).await;
    let cfg: Value = serde_json::from_slice(&cfg).unwrap();
    let bm = &cfg["basemap"];
    assert_eq!(bm["url"], "/api/map/basemap.pmtiles");
    assert_eq!((bm["min_zoom"].as_u64(), bm["max_zoom"].as_u64()), (Some(0), Some(9)));
    assert_eq!(bm["glyphs"], "/api/map/fonts/{fontstack}/{range}.pbf");
    assert_eq!(bm["sprites"], serde_json::json!(["dark"]));
    assert!(cfg["attribution"].as_str().unwrap().contains("OpenStreetMap"));

    let (status, headers, body) = get(&app, "/api/map/basemap.pmtiles", Some("bytes=0-126")).await;
    assert_eq!(status, 206);
    assert!(body.starts_with(b"PMTiles") && body.len() == 127);
    assert!(headers["content-range"].to_str().unwrap().starts_with("bytes 0-126/"));

    let (status, headers, body) =
        get(&app, "/api/map/fonts/Noto%20Sans%20Regular,Arial%20Unicode%20MS%20Regular/0-255.pbf", None)
            .await;
    assert_eq!((status, body.as_slice()), (200, b"glyphs".as_slice()));
    assert!(headers["cache-control"].to_str().unwrap().contains("private"));
    assert_eq!(get(&app, "/api/map/fonts/Noto%20Sans%20Regular/256-511.pbf", None).await.0, 404);
    assert_eq!(get(&app, "/api/map/fonts/..%2F..%2Fbasemap/0-255.pbf", None).await.0, 404);
    let (_, _, sprite) = get(&app, "/api/map/sprites/dark.json", None).await;
    assert_eq!(serde_json::from_slice::<Value>(&sprite).unwrap(), serde_json::json!({"a": {}}));
    let (status, headers, _) = get(&app, "/api/map/sprites/dark@2x.png", None).await;
    assert_eq!((status, headers["content-type"].to_str().unwrap()), (200, "image/png"));
    assert_eq!(get(&app, "/api/map/sprites/dark.svg", None).await.0, 404);
    assert_eq!(get(&app, "/api/map/sprites/..%2Fbasemap.json", None).await.0, 404);
}

#[tokio::test]
async fn geo003_tiles_from_cache_then_from_the_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, tiles, _) = app(tmp.path(), r#"{"direct": {}}"#);
    let (status, headers, body) = get(&app, "/api/map/tiles/sat/3/1/2", None).await;
    assert_eq!((status, headers["content-type"].to_str().unwrap()), (200, "image/jpeg"));
    assert_eq!(body, jpeg());
    assert_eq!(*tiles.calls.lock().unwrap(), [("sat".to_owned(), 3, 1, 2)]);
    assert_eq!(get(&app, "/api/map/tiles/sat/3/1/2", None).await.0, 200);
    assert_eq!(tiles.calls.lock().unwrap().len(), 1, "served from the cache");

    *tiles.outcome.lock().unwrap() = "absent";
    assert_eq!(get(&app, "/api/map/tiles/sat/3/1/3", None).await.0, 204);
    *tiles.outcome.lock().unwrap() = "timeout";
    assert_eq!(get(&app, "/api/map/tiles/sat/3/1/4", None).await.0, 504);
    *tiles.outcome.lock().unwrap() = "error";
    let (status, _, body) = get(&app, "/api/map/tiles/sat/3/1/5", None).await;
    assert_eq!(status, 503);
    assert!(String::from_utf8_lossy(&body).contains("502"));
}

#[tokio::test]
async fn geo003_tile_requests_outside_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, tiles, _) = app(tmp.path(), r#"{"direct": {}}"#);
    assert_eq!(get(&app, "/api/map/tiles/nope/3/1/2", None).await.0, 404);
    assert_eq!(get(&app, "/api/map/tiles/sat/19/1/2", None).await.0, 404); // above max_zoom
    assert_eq!(get(&app, "/api/map/tiles/sat/3/8/2", None).await.0, 404); // x outside z3
    assert_eq!(get(&app, "/api/map/tiles/..%2F..%2Fx/3/1/2", None).await.0, 404);
    assert!(tiles.calls.lock().unwrap().is_empty());
}

// ---------- the worker's tile service ----------

async fn redis() -> MultiplexedConnection {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait")
}

#[tokio::test]
async fn geo003_tile_service_fetches_caches_and_marks_absent() {
    let up = common::upstream(Arc::new(|url, _| match url {
        "http://tiles.example.org/3/2/1.jpg" => (200, jpeg()),
        "http://tiles.example.org/3/2/2.jpg" => (200, b"<html>blocked</html>".to_vec()),
        "http://tiles.example.org/3/2/3.jpg" => (429, Vec::new()),
        "http://tiles.example.org/3/2/4.jpg" => (200, [jpeg(), vec![0u8; 3_000_000]].concat()),
        _ => (404, Vec::new()),
    }))
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (_, _, s) = app(tmp.path(), &up.routes_env("direct"));
    let mut conn = redis().await;
    let svc = TileService::new(s, conn.clone());
    let tile = svc.get("sat", 3, 1, 2).await.unwrap().unwrap();
    assert_eq!((tile.mime, tile.url.as_str()), ("image/jpeg", "http://tiles.example.org/3/2/1.jpg"));
    let again = svc.get("sat", 3, 1, 2).await.unwrap().unwrap();
    assert_eq!(again.data, jpeg());
    assert_eq!(up.seen().len(), 1, "cached");
    assert_eq!(svc.get("sat", 3, 0, 0).await.unwrap(), None); // 404: absent, remembered
    assert_eq!(svc.get("sat", 3, 0, 0).await.unwrap(), None);
    assert_eq!(up.seen().len(), 2);
    let err = svc.get("sat", 3, 2, 2).await.unwrap_err();
    assert!(err.to_string().contains("not a PNG"), "{err}");
    let err = svc.get("sat", 3, 3, 2).await.unwrap_err();
    assert_eq!(err.adapter().map(|e| e.class), Some(ErrorClass::RateLimited));
    let err = svc.get("sat", 3, 4, 2).await.unwrap_err();
    assert!(err.to_string().contains("larger"), "{err}");
    let exists: bool = conn.exists("ratelimit:tiles:sat").await.unwrap();
    assert!(exists, "every fetch took a token of the source's bucket");
    svc.close();
}

#[tokio::test]
async fn geo003_elevation_source_is_no_map_layer_and_never_the_default() {
    let up = common::upstream(Arc::new(|url, _| match url {
        "http://dem.example.org/9/266/180.png" => (200, PNG.to_vec()),
        _ => (404, Vec::new()),
    }))
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (app, _, s) = app(tmp.path(), &up.routes_env("direct"));
    let (_, _, cfg) = get(&app, "/api/map/config", None).await;
    let cfg: Value = serde_json::from_slice(&cfg).unwrap();
    let names: Vec<&str> =
        cfg["imagery"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["sat"]);
    let mut conn = redis().await;
    let svc = TileService::new(s, conn.clone());
    assert_eq!(svc.default_source().unwrap(), "sat");
    assert_eq!(svc.source("terrain").unwrap().encoding, TileEncoding::Terrarium);
    assert_eq!(svc.source("sat").unwrap().encoding, TileEncoding::Image);
    let tile = svc.get("terrain", 9, 266, 180).await.unwrap().unwrap();
    assert_eq!(tile.mime, "image/png");
    assert_eq!(up.seen(), ["http://dem.example.org/9/266/180.png"]);
    let exists: bool = conn.exists("ratelimit:tiles:terrain").await.unwrap();
    assert!(exists);
}

#[tokio::test]
async fn nfr009_tile_service_fails_closed_when_route_down() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, _, s) = app(tmp.path(), r#"{"direct":{"proxy":"http://127.0.0.1:9"}}"#);
    let svc = TileService::new(s, redis().await);
    let err = svc.get("sat", 3, 6, 6).await.unwrap_err();
    assert_eq!(err.adapter().map(|e| e.class), Some(ErrorClass::SourceUnavailable));
    assert!(err.to_string().contains("down"), "{err}");
}
