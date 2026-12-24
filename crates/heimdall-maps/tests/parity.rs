//! The crate against what the Python reference wrote (docs/08 §8 rule 2): fixtures from
//! `scripts/rust_parity/maps_fixtures.py`.
//!
//! - `pmtiles.json`: tile ids, headers, directories, `find_tile`; archives the `pmtiles` writer
//!   wrote, which the Rust writer must rebuild byte for byte.
//! - `extract.json`: extracts (output SHA-256, stats, progress lines, the reads made, metadata),
//!   `plan`, `_spans`, and `json.loads`/`json.dumps`.
//! - `basemap.json`: `urljoin`, the build list, glyph and sprite paths, `fetch_basemap` end to end.
//! - `routes.json`: the map routes on map directories the fixture describes.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_core::config::Settings;
use heimdall_core::errors::AdapterError;
use heimdall_imaging::tilemath::BBox;
use heimdall_maps::basemap::{FetchOptions, MapPaths, fetch_basemap, pick_build};
use heimdall_maps::extract::{ExtractOptions, RangeReader, extract, plan, spans};
use heimdall_maps::pmtiles::{
    Compression, Entry, Header, TileType, Writer, deserialize_directory, deserialize_header, find_tile,
    serialize_directory, serialize_header, tileid_to_zxy, zxy_to_tileid,
};
use heimdall_maps::pyjson::{LoadError, PyJson, loads_bytes, loads_str};
use heimdall_maps::tiles::TileCache;
use heimdall_maps::{MapError, MapsState, TileRequestError, TileRequester, router};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tower::ServiceExt;

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn b64(v: &Value) -> Vec<u8> {
    STANDARD.decode(v.as_str().unwrap()).unwrap()
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap()
}

fn entries(v: &Value) -> Vec<Entry> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|e| Entry { tile_id: u(&e[0]), offset: u(&e[1]), length: u(&e[2]), run_length: u(&e[3]) })
        .collect()
}

fn header_fields(h: &Header) -> Value {
    json!({
        "version": 3,
        "root_offset": h.root_offset, "root_length": h.root_length,
        "metadata_offset": h.metadata_offset, "metadata_length": h.metadata_length,
        "leaf_directory_offset": h.leaf_directory_offset, "leaf_directory_length": h.leaf_directory_length,
        "tile_data_offset": h.tile_data_offset, "tile_data_length": h.tile_data_length,
        "addressed_tiles_count": h.addressed_tiles_count, "tile_entries_count": h.tile_entries_count,
        "tile_contents_count": h.tile_contents_count, "clustered": h.clustered,
        "internal_compression": h.internal_compression as u8, "tile_compression": h.tile_compression as u8,
        "tile_type": h.tile_type as u8, "min_zoom": h.min_zoom, "max_zoom": h.max_zoom,
        "min_lon_e7": h.min_lon_e7, "min_lat_e7": h.min_lat_e7, "max_lon_e7": h.max_lon_e7, "max_lat_e7": h.max_lat_e7,
        "center_zoom": h.center_zoom, "center_lon_e7": h.center_lon_e7, "center_lat_e7": h.center_lat_e7,
    })
}

/// Rebuilds a source from its recipe with the Rust writer.
fn build_source(src: &Value) -> Vec<u8> {
    let h = &src["header"];
    let mut header = Header::for_writer(
        TileType::from_u8(h["tile_type"].as_u64().unwrap() as u8).unwrap(),
        Compression::from_u8(h["tile_compression"].as_u64().unwrap() as u8).unwrap(),
    );
    header.min_lon_e7 = h["min_lon_e7"].as_i64().unwrap() as i32;
    header.min_lat_e7 = h["min_lat_e7"].as_i64().unwrap() as i32;
    header.max_lon_e7 = h["max_lon_e7"].as_i64().unwrap() as i32;
    header.max_lat_e7 = h["max_lat_e7"].as_i64().unwrap() as i32;
    header.center_zoom = h["center_zoom"].as_u64().unwrap() as u8;
    header.center_lon_e7 = h["center_lon_e7"].as_i64().unwrap() as i32;
    header.center_lat_e7 = h["center_lat_e7"].as_i64().unwrap() as i32;
    let mut w = Writer::new(Vec::new()).unwrap();
    for t in src["tiles"].as_array().unwrap() {
        w.write_tile(u(&t[0]), &b64(&t[1])).unwrap();
    }
    let meta = loads_str(src["metadata"].as_str().unwrap()).unwrap();
    w.finalize(header, &meta).unwrap().1
}

fn patched(src: &Value) -> Vec<u8> {
    let mut data = b64(&src["archive"]);
    for p in src["patches"].as_array().unwrap() {
        let off = u(&p[0]) as usize;
        let val = hex::decode(p[1].as_str().unwrap()).unwrap();
        data[off..off + val.len()].copy_from_slice(&val);
    }
    data
}

#[test]
fn pmtiles_matches_the_python_package() {
    let f = fixture("pmtiles.json");
    for c in f["ids"].as_array().unwrap() {
        let (z, x, y) = (u(&c[0]) as u32, u(&c[1]), u(&c[2]));
        assert_eq!(zxy_to_tileid(z, x, y), Some(u(&c[3])), "{c}");
        assert_eq!(tileid_to_zxy(u(&c[3])), Some((z, x, y)));
    }
    for c in f["ids_back"].as_array().unwrap() {
        let zxy = tileid_to_zxy(u(&c[0])).unwrap();
        assert_eq!(json!([zxy.0, zxy.1, zxy.2]), c[1]);
    }
    for c in f["bad_ids"].as_array().unwrap() {
        assert_eq!(zxy_to_tileid(u(&c[0]) as u32, u(&c[1]), u(&c[2])), None);
    }
    for d in f["directories"].as_array().unwrap() {
        let e = entries(&d["entries"]);
        let raw = serialize_directory(&e);
        assert_eq!(hex::encode(&raw), d["bytes"].as_str().unwrap());
        let back = deserialize_directory(&raw).unwrap();
        assert_eq!(back, entries(&d["back"]));
        for p in d["find"].as_array().unwrap() {
            assert_eq!(find_tile(&back, u(&p[0])).map(|e| e.tile_id), p[1].as_u64(), "probe {}", p[0]);
        }
    }
    for h in f["headers"].as_array().unwrap() {
        let bytes = hex::decode(h["bytes"].as_str().unwrap()).unwrap();
        match deserialize_header(&bytes) {
            Ok(got) => {
                assert_eq!(header_fields(&got), h["header"], "{}", h["name"]);
                assert_eq!(hex::encode(serialize_header(&got)), h["again"].as_str().unwrap());
            }
            Err(e) => assert_eq!(e.kind, h["error"].as_str().unwrap(), "{}", h["name"]),
        }
    }
    for (name, src) in f["sources"].as_object().unwrap() {
        if src.get("tiles").is_some() {
            assert!(build_source(src) == b64(&src["archive"]), "the writer rebuilds {name}");
        }
    }
}

struct MemoryReader {
    data: Vec<u8>,
    calls: Mutex<Vec<(u64, u64)>>,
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

fn bbox(v: &Value) -> Option<BBox> {
    v.as_array().map(|b| BBox {
        west: b[0].as_f64().unwrap(),
        south: b[1].as_f64().unwrap(),
        east: b[2].as_f64().unwrap(),
        north: b[3].as_f64().unwrap(),
    })
}

fn sha(data: &[u8]) -> String {
    common::sha256_hex(data)
}

#[tokio::test]
async fn extracts_match_python() {
    let f = fixture("extract.json");
    let p = fixture("pmtiles.json");
    let big = common::big_archive();
    assert_eq!(sha(&big), f["big"]["sha256"].as_str().unwrap(), "the big source rebuilds byte for byte");
    for case in f["cases"].as_array().unwrap() {
        let source = case["source"].as_str().unwrap();
        let data = if source == "big" {
            big.clone()
        } else if let Some(junk) = source.strip_prefix("junk:") {
            STANDARD.decode(junk).unwrap()
        } else {
            patched(&p["sources"][source])
        };
        let o = &case["options"];
        let options = ExtractOptions {
            world_zoom: u(&o["world_zoom"]) as u32,
            bbox: bbox(&o["bbox"]),
            max_zoom: u(&o["max_zoom"]) as u32,
            max_tiles: u(&o["max_tiles"]),
            extra_metadata: o.get("extra").and_then(Value::as_str).map(|t| loads_str(t).unwrap()),
        };
        let reader = MemoryReader { data, calls: Mutex::default() };
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("sub").join("basemap.pmtiles");
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = said.clone();
        let result =
            extract(&reader, &out, &options, &move |m: &str| log.lock().unwrap().push(m.to_owned())).await;
        let e = &case["expect"];
        let what = format!("{source} {o}");
        assert_eq!(json!(*said.lock().unwrap()), e["said"], "{what}");
        match result {
            Err(MapError::Extract(msg)) => {
                assert_eq!(e["error"].as_str(), Some(msg.as_str()), "{what}");
                assert_eq!(out.exists(), e["exists"].as_bool().unwrap());
            }
            Err(other) => assert!(e.get("raises").is_some(), "{what}: {other}"),
            Ok(stats) => {
                let written = std::fs::read(&out).unwrap();
                assert_eq!(sha(&written), e["sha256"].as_str().unwrap_or("an error"), "{what}");
                let h = stats.header.unwrap();
                assert_eq!(
                    json!({
                        "tiles": stats.tiles, "unique": stats.unique, "bytes": stats.bytes, "requests": stats.requests,
                        "min_zoom": h.min_zoom, "max_zoom": h.max_zoom, "center_zoom": h.center_zoom,
                        "center_lon_e7": h.center_lon_e7, "center_lat_e7": h.center_lat_e7,
                    }),
                    e["stats"],
                    "{what}"
                );
                let mut calls = reader.calls.lock().unwrap().clone();
                calls.sort_unstable();
                assert_eq!(json!(calls), e["calls"], "{what}");
                let start = h.metadata_offset as usize;
                let meta = heimdall_maps::pmtiles::gzip_decompress(
                    &written[start..start + h.metadata_length as usize],
                )
                .unwrap();
                assert_eq!(
                    loads_bytes(&meta).unwrap().dumps(None),
                    e["metadata"].as_str().unwrap(),
                    "{what}"
                );
            }
        }
    }
}

#[test]
fn plans_and_spans_match_python() {
    let f = fixture("extract.json");
    for c in f["plans"].as_array().unwrap() {
        let a = &c["args"];
        let got = plan(u(&a[0]) as u32, bbox(&a[1]), u(&a[2]) as u32, u(&a[3]) as u32, u(&a[4]));
        match got {
            Ok(p) => assert_eq!(json!([p.world_zoom, p.max_zoom, p.tiles]), c["plan"], "{a}"),
            Err(e) => assert_eq!(c["error"].as_str(), Some(e.to_string().as_str()), "{a}"),
        }
    }
    for c in f["spans"].as_array().unwrap() {
        let chunks: Vec<(u64, u64)> =
            c["chunks"].as_array().unwrap().iter().map(|p| (u(&p[0]), u(&p[1]))).collect();
        let got: Vec<Value> = spans(&chunks).into_iter().map(|(s, l, m)| json!([s, l, m])).collect();
        assert_eq!(json!(got), c["spans"]);
    }
}

#[test]
fn json_reads_and_writes_as_python() {
    let f = fixture("extract.json");
    for c in f["json"].as_array().unwrap() {
        let got = if c["kind"] == "str" {
            loads_str(c["data"].as_str().unwrap())
        } else {
            loads_bytes(&b64(&c["data"]))
        };
        match (got, c.get("error").and_then(Value::as_str)) {
            (Ok(v), None) => {
                assert_eq!(v.dumps(None), c["dumps"].as_str().unwrap(), "{c}");
                assert_eq!(v.dumps(Some(2)), c["indent"].as_str().unwrap(), "{c}");
            }
            (Err(LoadError::Value(_)), Some("value")) | (Err(LoadError::Recursion), Some("recursion")) => {}
            (got, want) => panic!("{c}: got {got:?}, Python {want:?}"),
        }
    }
}

#[test]
fn basemap_helpers_match_python() {
    let f = fixture("basemap.json");
    for c in f["urljoin"].as_array().unwrap() {
        let got = heimdall_maps::urljoin::urljoin(c[0].as_str().unwrap(), c[1].as_str().unwrap());
        assert_eq!(got, c[2].as_str().unwrap(), "{c}");
    }
    for c in f["builds"].as_array().unwrap() {
        match pick_build(&b64(&c["body"])) {
            Ok(b) => assert_eq!(c["build"].as_str(), Some(b.as_str()), "{c}"),
            Err(MapError::Extract(msg)) => assert_eq!(c["error"].as_str(), Some(msg.as_str()), "{c}"),
            Err(other) => assert!(c.get("raises").is_some(), "{c}: {other}"),
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    for file in f["files"].as_array().unwrap() {
        let p = tmp.path().join(file.as_str().unwrap());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    let paths = MapPaths::new(tmp.path());
    let rel =
        |p: Option<PathBuf>| p.map(|p| p.strip_prefix(tmp.path()).unwrap().to_string_lossy().into_owned());
    for c in f["glyphs"].as_array().unwrap() {
        let got = rel(paths.glyph(c[0].as_str().unwrap(), c[1].as_str().unwrap()));
        assert_eq!(json!(got), c[2], "{c}");
    }
    for c in f["sprites"].as_array().unwrap() {
        let got = rel(paths.sprite(c[0].as_str().unwrap(), c[1].as_bool().unwrap(), c[2].as_str().unwrap()));
        assert_eq!(json!(got), c[3], "{c}");
    }
}

/// The generator's made-up server, as the upstream behind the route's proxy.
fn fetch_answer(archive: Arc<Vec<u8>>) -> common::Answer {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\rIDATx\x9cc\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\x00\x00\x00\x00IEND\xaeB`\x82";
    Arc::new(move |url, headers| {
        if url == "http://meta.example.org/builds.json" {
            return (200, br#"[{"key": "20261216.pmtiles"}, {"key": "20261217.pmtiles"}]"#.to_vec());
        }
        if url == "http://meta.example.org/broken.json" {
            return (503, Vec::new());
        }
        if url.contains("/fonts/") {
            if url.ends_with("/fonts/Noto%20Sans%20Regular/0-255.pbf") {
                return (200, b"glyphs".to_vec());
            }
            if url.ends_with("/fonts/Noto%20Sans%20Regular/256-511.pbf") {
                return (200, b"more".to_vec());
            }
            return (404, Vec::new());
        }
        if url.ends_with("/sprites/v4/dark.json") {
            return (200, br#"{"icon": {"x": 0}}"#.to_vec());
        }
        if url.ends_with("/sprites/v4/huge.png") {
            return (200, vec![0u8; 5_000_001]);
        }
        if url.contains("/sprites/") {
            return (if url.contains("light") { 404 } else { 200 }, PNG.to_vec());
        }
        if url.ends_with(".pmtiles") {
            let range = headers.get("range").and_then(|v| v.to_str().ok());
            match range {
                Some(r) if !url.contains("noranges") => {
                    let (a, b) = r.trim_start_matches("bytes=").split_once('-').unwrap();
                    let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                    let end = (b + 1).min(archive.len());
                    return (206, archive[a.min(end)..end].to_vec());
                }
                _ => return (200, archive.to_vec()),
            }
        }
        (404, Vec::new())
    })
}

fn error_pair(e: &MapError) -> Value {
    match e {
        MapError::Extract(m) => json!(["ExtractError", m]),
        MapError::Adapter(a) => json!([a.error_class(), a.message]),
        MapError::Value(m) => json!(["ValueError", m]),
        other => json!(["other", other.to_string()]),
    }
}

fn files_under(root: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                let hash = if p.file_name().unwrap() == "basemap.json" {
                    Value::Null
                } else {
                    json!(sha(&std::fs::read(&p).unwrap()))
                };
                out.push(json!([rel, hash]));
            }
        }
    }
    out.sort_by_key(|v| v.to_string());
    out
}

#[tokio::test]
async fn fetch_basemap_matches_python() {
    let f = fixture("basemap.json");
    let up = common::upstream(fetch_answer(Arc::new(common::big_archive()))).await;
    let mut runs = Vec::new();
    for case in f["fetch"].as_array().unwrap().clone() {
        let routes = up.routes_env("vpn");
        runs.push(async move {
            let tmp = tempfile::tempdir().unwrap();
            let mut vars: Vec<(String, String)> = vec![
                ("HEIMDALL_EVIDENCE_DIR".into(), tmp.path().join("evidence").to_string_lossy().into_owned()),
                ("HEIMDALL_MAP__BUILDS_URL".into(), "http://meta.example.org/builds.json".into()),
                ("HEIMDALL_MAP__BUILD_BASE_URL".into(), "http://build.example.org/".into()),
                ("HEIMDALL_MAP__ASSETS_URL".into(), "http://assets.example.org/main/".into()),
                ("HEIMDALL_MAP__FONTSTACKS".into(), r#"["Noto Sans Regular", "Noto Sans Bold"]"#.into()),
                ("HEIMDALL_EGRESS__ROUTES".into(), routes),
            ];
            for (k, v) in case["env"].as_object().unwrap() {
                vars.retain(|(name, _)| name != k);
                vars.push((k.clone(), v.as_str().unwrap().to_owned()));
            }
            let settings = Settings::from_vars(vars).unwrap();
            let o = &case["options"];
            let options = FetchOptions {
                url: o["url"].as_str().map(str::to_owned),
                bbox: bbox(&o["bbox"]),
                world_zoom: o["world_zoom"].as_u64().map(|z| z as u32),
                max_zoom: o["max_zoom"].as_u64().map(|z| z as u32),
                assets: o["assets"].as_bool().unwrap(),
            };
            let said: Arc<Mutex<Vec<String>>> = Arc::default();
            let log = said.clone();
            let result =
                fetch_basemap(&settings, &options, &move |m: &str| log.lock().unwrap().push(m.to_owned()))
                    .await;
            let e = &case["expect"];
            assert_eq!(json!(*said.lock().unwrap()), e["said"], "{o}");
            let paths = MapPaths::of(&settings);
            match result {
                Ok(manifest) => {
                    let text = std::fs::read_to_string(paths.manifest()).unwrap();
                    let at = manifest.get("fetched_at").unwrap().as_text().unwrap();
                    assert_eq!(text.replace(&at, "<fetched_at>"), e["manifest"].as_str().unwrap(), "{o}");
                    assert_eq!(json!(files_under(&paths.root)), e["files"], "{o}");
                }
                Err(err) => assert_eq!(error_pair(&err), e["error"], "{o}"),
            }
        });
    }
    futures::future::join_all(runs).await;
    // Every URL Python asked for, Rust asked for (the runs share the upstream, so counts add up).
    let mut want: std::collections::BTreeMap<String, u64> = Default::default();
    for case in f["fetch"].as_array().unwrap() {
        // A failed run stops at a point that depends on timing in Python; only finished runs count.
        if case["expect"].get("error").is_some() {
            continue;
        }
        for s in case["expect"]["seen"].as_array().unwrap() {
            *want.entry(s[0].as_str().unwrap().to_owned()).or_default() += u(&s[1]);
        }
    }
    let mut got: std::collections::BTreeMap<String, u64> = Default::default();
    for s in up.seen() {
        *got.entry(s).or_default() += 1;
    }
    for (url, n) in want {
        assert!(got.get(&url).copied().unwrap_or(0) >= n, "{url} asked {n} times in Python");
    }
}

/// The worker, as the generator's `FakeTiles` plays it.
struct FakeTiles {
    cache: TileCache,
    outcome: Mutex<String>,
    calls: Mutex<Vec<Value>>,
}

#[async_trait]
impl TileRequester for FakeTiles {
    async fn request(
        &self,
        source: &str,
        z: i64,
        x: i64,
        y: i64,
        timeout: Duration,
    ) -> Result<bool, TileRequestError> {
        self.calls.lock().unwrap().push(json!([source, z, x, y, timeout.as_secs_f64()]));
        let outcome = self.outcome.lock().unwrap().clone();
        match outcome.as_str() {
            "ok" => {
                self.cache
                    .put(source, z, x, y, &[b"\xff\xd8\xff\xe0".as_slice(), &[0u8; 64]].concat())
                    .unwrap();
                Ok(true)
            }
            "absent" => {
                self.cache.put_absent(source, z, x, y).unwrap();
                Ok(false)
            }
            "nothing" => Ok(true),
            "timeout" => Err(TileRequestError::Timeout),
            "error" => {
                Err(TileRequestError::Adapter(AdapterError::source_unavailable("imagery sat: HTTP 502")))
            }
            _ => Err(TileRequestError::Other("RuntimeError".to_owned())),
        }
    }
}

const KEEP: [&str; 6] = [
    "content-type",
    "content-length",
    "cache-control",
    "accept-ranges",
    "content-range",
    "content-disposition",
];

#[tokio::test]
async fn routes_match_python() {
    let f = fixture("routes.json");
    for (i, w) in f["worlds"].as_array().unwrap().iter().enumerate() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("map");
        std::fs::create_dir_all(&root).unwrap();
        for entry in w["layout"].as_array().unwrap() {
            let p = root.join(entry[1].as_str().unwrap());
            if entry[0] == "dir" {
                std::fs::create_dir_all(&p).unwrap();
            } else {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, b64(&entry[2])).unwrap();
            }
        }
        for rel in w.get("stale").and_then(Value::as_array).into_iter().flatten() {
            let file = std::fs::File::options().append(true).open(root.join(rel.as_str().unwrap())).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)).unwrap();
        }
        let settings = Settings::from_vars([
            ("HEIMDALL_MAP__DIR", root.to_string_lossy().into_owned()),
            ("HEIMDALL_MAP__STREAM", "false".to_owned()),
            ("HEIMDALL_MAP__IMAGERY", w["imagery"].as_str().unwrap().to_owned()),
            ("HEIMDALL_MAP__TILE_WAIT_S", "7.5".to_owned()),
        ])
        .unwrap();
        let tiles = Arc::new(FakeTiles {
            cache: TileCache::new(root.join("tiles")),
            outcome: Mutex::new("ok".into()),
            calls: Mutex::default(),
        });
        let app: Router = Router::new()
            .nest("/api", router(MapsState { settings: Arc::new(settings), tiles: tiles.clone() }))
            .fallback(heimdall_http::fallback::fallback);
        for req in w["requests"].as_array().unwrap() {
            let outcome = match req.get("outcome").and_then(Value::as_str).unwrap_or("ok") {
                "garbage" => "nothing",
                o => o.trim_start_matches("stale-"),
            };
            *tiles.outcome.lock().unwrap() = outcome.to_owned();
            let before = tiles.calls.lock().unwrap().len();
            let path = req["path"].as_str().unwrap();
            let mut r = Request::builder().uri(path);
            for (k, v) in req.get("headers").and_then(Value::as_object).into_iter().flatten() {
                r = r.header(k.as_str(), v.as_str().unwrap());
            }
            let res = app.clone().oneshot(r.body(Body::empty()).unwrap()).await.unwrap();
            let status = res.status().as_u16();
            let ct =
                res.headers().get("content-type").map(|v| v.to_str().unwrap().to_owned()).unwrap_or_default();
            let json_like = ct.starts_with("application/json") || ct.starts_with("application/problem+json");
            let mut headers: Vec<Value> = res
                .headers()
                .iter()
                .filter(|(k, _)| KEEP.contains(&k.as_str()))
                // The server adds the length of a JSON body (the body itself is compared below), and
                // hyper drops the zero length axum puts on a 204.
                .filter(|(k, _)| !((json_like || status == 204) && k.as_str() == "content-length"))
                .map(|(k, v)| json!([k.as_str(), v.to_str().unwrap()]))
                .collect();
            headers.sort_by_key(|v| v.to_string());
            let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
            let e = &req["expect"];
            let what = format!("world {i} {path}");
            assert_eq!(
                status,
                e["status"].as_u64().unwrap() as u16,
                "{what}: {}",
                String::from_utf8_lossy(&body)
            );
            let mut want: Vec<Value> = e["headers"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|h| !(json_like && h[0] == "content-length"))
                .cloned()
                .collect();
            want.sort_by_key(|v| v.to_string());
            assert_eq!(headers, want, "{what}");
            assert_eq!(String::from_utf8_lossy(&body), String::from_utf8_lossy(&b64(&e["body"])), "{what}");
            let asked: Vec<Value> = tiles.calls.lock().unwrap()[before..].to_vec();
            assert_eq!(json!(asked), e["asked"], "{what}");
        }
    }
}

#[test]
fn pyjson_round_trips_metadata() {
    let v = PyJson::object([("a", PyJson::int(1))]);
    assert_eq!(v.dumps(None), r#"{"a": 1}"#);
}
