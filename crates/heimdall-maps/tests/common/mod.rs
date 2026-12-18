//! Shared by the integration tests: a stand-in for the upstream servers, reached the way egress
//! reaches everything, through the route's HTTP proxy. The client sends absolute URLs to the proxy
//! (`GET http://tiles.example.org/3/2/1.jpg`), so the stand-in sees the URL the code asked for, and
//! the test needs no DNS and no network beyond loopback.
#![allow(clippy::unwrap_used, dead_code)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;

/// What the stand-in answers: status and body for a URL and the request's headers.
pub type Answer = Arc<dyn Fn(&str, &HeaderMap) -> (u16, Vec<u8>) + Send + Sync>;

pub struct Upstream {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<String>>>,
}

impl Upstream {
    /// The route table naming this stand-in as route `name`'s proxy.
    pub fn routes_env(&self, name: &str) -> String {
        format!(r#"{{"{name}": {{"proxy": "http://127.0.0.1:{}"}}}}"#, self.port)
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

pub async fn upstream(answer: Answer) -> Upstream {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let answer = answer.clone();
        let log = log.clone();
        async move {
            let url = req.uri().to_string();
            log.lock().unwrap().push(url.clone());
            let (status, body) = answer(&url, req.headers());
            let mut res = Response::new(Body::from(body));
            *res.status_mut() = StatusCode::from_u16(status).unwrap();
            res
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Upstream { port, seen }
}

/// `tile_bytes()` of the generator: the content of a tile in the made-up archives.
pub fn tile_bytes(tid: u64) -> Vec<u8> {
    let (z, x, y) = heimdall_maps::pmtiles::tileid_to_zxy(tid).unwrap();
    if z >= 7 && (x + y) % 5 == 0 {
        return b"ocean".to_vec();
    }
    format!("{z}/{x}/{y}").as_bytes().repeat((1 + (x * 7 + y * 13) % 11) as usize)
}

/// The generator's big source: the whole world to z7, Berlin with a 3° margin to z9; enough
/// entries for leaf directories.
pub fn big_archive() -> Vec<u8> {
    use heimdall_imaging::tilemath::{BBox, tiles_in_bbox};
    use heimdall_maps::pmtiles::{Compression, Header, TileType, Writer, zxy_to_tileid};
    let mut ids: std::collections::BTreeSet<u64> = (0..zxy_to_tileid(8, 0, 0).unwrap()).collect();
    let margin = BBox { west: 13.3 - 3.0, south: 52.45 - 3.0, east: 13.5 + 3.0, north: 52.55 + 3.0 };
    for z in 8..=9 {
        ids.extend(tiles_in_bbox(&margin, z).map(|(x, y)| zxy_to_tileid(z, x, y).unwrap()));
    }
    let mut w = Writer::new(Vec::new()).unwrap();
    for id in ids {
        w.write_tile(id, &tile_bytes(id)).unwrap();
    }
    let mut header = Header::for_writer(TileType::Mvt, Compression::Gzip);
    header.min_lat_e7 = -850_000_000;
    header.max_lat_e7 = 850_000_000;
    let meta = heimdall_maps::pyjson::loads_str(r#"{"name": "test source", "vector_layers": []}"#).unwrap();
    w.finalize(header, &meta).unwrap().1
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data))
}
