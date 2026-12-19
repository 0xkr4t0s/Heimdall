//! Synthetic elevation tiles for the tests: terrarium PNGs cut from a named height function of
//! latitude and longitude, computed as `scripts/rust_parity/geo_terrain_fixtures.py` (and the
//! Python tests) compute them, so a tile here has the pixels of the reference's.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use heimdall_adapter_geo_terrain::npy;
use heimdall_adapter_geo_terrain::skyline::{self, EARTH_RADIUS_M};
use heimdall_adapter_sdk::context::MapTile;
use serde_json::Value;
use time::macros::datetime;

pub const M_PER_DEG: f64 = std::f64::consts::PI * EARTH_RADIUS_M / 180.0;

/// lat, lon, height m, width m: an invented range around 46.3 N 8.0 E.
pub const PEAKS: [(f64, f64, f64, f64); 9] = [
    (46.42, 7.92, 2600.0, 2500.0),
    (46.45, 8.02, 3400.0, 1800.0),
    (46.41, 8.11, 2900.0, 3000.0),
    (46.47, 8.20, 3800.0, 2200.0),
    (46.36, 7.80, 2200.0, 2000.0),
    (46.39, 8.27, 2500.0, 1500.0),
    (46.20, 8.05, 1900.0, 3500.0),
    (46.24, 7.85, 3100.0, 2000.0),
    (46.17, 8.22, 2700.0, 2600.0),
];

/// A height function, as the generator names it (`{"kind": ...}`).
#[derive(Debug, Clone, PartialEq)]
pub enum Spec {
    /// Flat ground at sea level, and a plateau `height` m high everywhere north of `edge_lat`.
    Plateau {
        edge_lat: f64,
        height: f64,
    },
    Massif,
    /// A ridge along 179.9° W.
    Ridge,
    Waves {
        a: f64,
        f: f64,
        g: f64,
        base: f64,
    },
    Flat {
        height: f64,
    },
}

impl Spec {
    pub fn from_json(v: &Value) -> Self {
        let f = |k: &str| v[k].as_f64().unwrap();
        match v["kind"].as_str().unwrap() {
            "plateau" => Spec::Plateau { edge_lat: f("edge_lat"), height: f("height") },
            "massif" => Spec::Massif,
            "ridge" => Spec::Ridge,
            "waves" => Spec::Waves { a: f("a"), f: f("f"), g: f("g"), base: f("base") },
            "flat" => Spec::Flat { height: v.get("height").and_then(Value::as_f64).unwrap_or(0.0) },
            other => panic!("unknown height function {other}"),
        }
    }

    pub fn height(&self, lat: f64, lon: f64) -> f64 {
        match *self {
            Spec::Plateau { edge_lat, height } => {
                if lat >= edge_lat {
                    height
                } else {
                    0.0
                }
            }
            Spec::Massif => {
                let mut out = 400.0;
                for (plat, plon, height, width) in PEAKS {
                    let north = (lat - plat) * M_PER_DEG;
                    let east = (lon - plon) * M_PER_DEG * plat.to_radians().cos();
                    out += height * (-(north * north + east * east) / (2.0 * (width * width))).exp();
                }
                out
            }
            Spec::Ridge => {
                let east_m = (npy::rem(lon + 179.9 + 180.0, 360.0) - 180.0) * 77_000.0;
                let q = east_m / 1500.0;
                1500.0 * (-(q * q)).exp() + 0.0 * lat
            }
            Spec::Waves { a, f, g, base } => base + a * (lat * f).sin() * (lon * g).cos(),
            Spec::Flat { height } => 0.0 * lat + 0.0 * lon + height,
        }
    }
}

/// The terrarium PNG of one tile: `spec` sampled at its pixel centres.
pub fn tile_png(spec: &Spec, z: i64, x: i64, y: i64) -> Vec<u8> {
    let n = (1_i64 << z) as f64;
    let frac = |t: i64, i: usize| (t as f64 + (i as f64 + 0.5) / 256.0) / n;
    let lons: Vec<f64> = (0..256).map(|i| frac(x, i) * 360.0 - 180.0).collect();
    let lats: Vec<f64> = (0..256)
        .map(|i| (std::f64::consts::PI * (1.0 - 2.0 * frac(y, i))).sinh().atan().to_degrees())
        .collect();
    let mut grid = Vec::with_capacity(256 * 256);
    for lat in &lats {
        for lon in &lons {
            grid.push(spec.height(*lat, *lon));
        }
    }
    skyline::encode_terrarium(&grid, 256)
}

type TileCache = HashMap<(i64, i64, i64), Vec<u8>>;

pub type TileFn = Arc<dyn Fn(Option<&str>, i64, i64, i64) -> Option<MapTile> + Send + Sync>;

/// A tile source over `spec`, with tiles already cut shared between calls.
pub fn synthetic(spec: Spec, encoding: &str, missing: Vec<(i64, i64, i64)>) -> TileFn {
    let cache: Arc<Mutex<TileCache>> = Arc::default();
    let encoding = encoding.to_owned();
    Arc::new(move |source, z, x, y| {
        if missing.contains(&(z, x, y)) {
            return None;
        }
        let data = cache.lock().unwrap().entry((z, x, y)).or_insert_with(|| tile_png(&spec, z, x, y)).clone();
        Some(MapTile {
            source: source.unwrap_or("terrain").to_owned(),
            z,
            x,
            y,
            data,
            mime: "image/png".to_owned(),
            encoding: encoding.clone(),
            url: format!("https://dem.example.org/{z}/{x}/{y}.png"),
            fetched_at: datetime!(2026-12-18 09:30:15.25 UTC),
        })
    })
}
