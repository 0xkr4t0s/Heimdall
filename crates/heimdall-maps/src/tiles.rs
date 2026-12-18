//! The imagery tile service (13 §8, ADR-0030), ported from `maps/tiles.py`: configured XYZ sources,
//! fetched in the worker through `heimdall-egress`, cached on disk, served by the API from the cache.
//!
//! The API never calls out. On a cache miss it asks the worker (a [`crate::TileRequester`]) and
//! waits up to `map.tile_wait_s`. `geo_tiles` runs get tiles through the same service (the run
//! context's `map_tile`), so they share the cache and the rate limit.
//!
//! Cache layout: `tiles/<source>/<z>/<x>/<y>` holds the image bytes as received; `<y>.absent` marks
//! a tile the source answered 404 (or 204) for. Either is fetched again after the source's
//! `refresh_days`.

use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use heimdall_core::config::{ImagerySource, Settings, TileEncoding};
use heimdall_core::errors::AdapterError;
use heimdall_egress::{
    HttpClientOptions, LimitError, ROUTE_CHECK_TIMEOUT, RateLimit, RateLimiter, build_http_client,
    check_public_url, ensure_route_up, route_for,
};
use heimdall_imaging::tilemath::valid_tile;
use redis::aio::ConnectionLike;
use regex::Regex;
use reqwest::Client;

use crate::MapError;
use crate::basemap::transport_error_name;
use crate::pystr::{match_dollar, py_repr};

static SOURCE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,31}$").unwrap_or_else(|_| unreachable!()));

/// `SOURCE_NAME.match(name)` (Python's `$` lets one final newline through).
pub fn source_name_ok(name: &str) -> bool {
    match_dollar(&SOURCE_NAME, name).is_some()
}

/// The image type from its leading bytes: PNG, JPEG or WebP, else `None`.
pub fn sniff_image(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if data.get(..4) == Some(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    None
}

/// A tile.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub data: Vec<u8>,
    pub mime: &'static str,
    /// Unix seconds.
    pub fetched_at: f64,
    /// Where it came from (the filled template); empty when read from the cache alone.
    pub url: String,
}

/// What the cache holds for a tile.
#[derive(Debug, Clone, PartialEq)]
pub enum Cached {
    /// The image.
    Tile(Tile),
    /// The source has no such tile (Python's `False`).
    Absent,
    /// Not cached, or stale (Python's `None`).
    Miss,
}

/// `tile_url()`.
pub fn tile_url(source: &ImagerySource, z: i64, x: i64, y: i64) -> String {
    source.url.replace("{z}", &z.to_string()).replace("{x}", &x.to_string()).replace("{y}", &y.to_string())
}

/// `check_source()`.
pub fn check_source(name: &str, source: &ImagerySource) -> Result<(), AdapterError> {
    if !source_name_ok(name) {
        return Err(AdapterError::not_configured(format!(
            "imagery source name {}: use a-z, 0-9, _ and -",
            py_repr(name)
        )));
    }
    if !["{z}", "{x}", "{y}"].iter().all(|p| source.url.contains(p)) {
        return Err(AdapterError::not_configured(format!(
            "imagery source {name}: url needs {{z}}, {{x}} and {{y}}"
        )));
    }
    Ok(())
}

fn unix_seconds(t: SystemTime) -> f64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

fn now() -> f64 {
    unix_seconds(SystemTime::now())
}

/// The tile cache under `<map_dir>/tiles`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileCache {
    pub root: PathBuf,
}

impl TileCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, source: &str, z: i64, x: i64, y: i64) -> Result<PathBuf, MapError> {
        if !source_name_ok(source) || !valid_tile(z, x, y) {
            return Err(AdapterError::invalid_input("bad tile address").into());
        }
        Ok(self.root.join(source).join(z.to_string()).join(x.to_string()).join(y.to_string()))
    }

    fn absent_path(path: &Path) -> PathBuf {
        let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".absent");
        path.with_file_name(name)
    }

    /// The cached tile; `Absent` when the source has no such tile; `Miss` when not cached or
    /// older than `max_age_s`.
    pub fn get(&self, source: &str, z: i64, x: i64, y: i64, max_age_s: f64) -> Result<Cached, MapError> {
        let path = self.path(source, z, x, y)?;
        let now = now();
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                match std::fs::metadata(Self::absent_path(&path)) {
                    Ok(m) => {
                        if now - unix_seconds(m.modified()?) < max_age_s {
                            return Ok(Cached::Absent);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
                return Ok(Cached::Miss);
            }
            Err(e) => return Err(e.into()),
        };
        let mtime = unix_seconds(meta.modified()?);
        if now - mtime >= max_age_s {
            return Ok(Cached::Miss);
        }
        let data = std::fs::read(&path)?;
        // Never written that way; treated as missing.
        let Some(mime) = sniff_image(&data) else { return Ok(Cached::Miss) };
        Ok(Cached::Tile(Tile { data, mime, fetched_at: mtime, url: String::new() }))
    }

    /// Stores a tile (through a temporary file renamed into place) and drops its absent marker.
    pub fn put(&self, source: &str, z: i64, x: i64, y: i64, data: &[u8]) -> Result<(), MapError> {
        let path = self.path(source, z, x, y)?;
        let dir = path.parent().unwrap_or(&self.root);
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::Builder::new().prefix(".part-").tempfile_in(dir)?;
        tmp.write_all(data)?;
        tmp.persist(&path).map_err(|e| MapError::Io(e.error))?;
        remove_if_there(&Self::absent_path(&path))?;
        Ok(())
    }

    /// Marks a tile the source doesn't have, and drops any image stored for it.
    pub fn put_absent(&self, source: &str, z: i64, x: i64, y: i64) -> Result<(), MapError> {
        let path = self.path(source, z, x, y)?;
        std::fs::create_dir_all(path.parent().unwrap_or(&self.root))?;
        // `Path.touch()`: created, or its time set to now.
        let marker = std::fs::OpenOptions::new().create(true).append(true).open(Self::absent_path(&path))?;
        marker.set_modified(SystemTime::now())?;
        remove_if_there(&path)?;
        Ok(())
    }
}

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Fetches and caches imagery tiles. One per worker process; clients are kept per egress route.
/// `C` is the Redis connection the rate limit buckets live on.
pub struct TileService<C> {
    settings: Settings,
    redis: C,
    pub cache: TileCache,
    clients: Mutex<HashMap<String, Client>>,
}

impl<C: ConnectionLike + Clone + Send + Sync> TileService<C> {
    pub fn new(settings: Settings, redis: C) -> Self {
        let cache = TileCache::new(settings.map_dir().join("tiles"));
        Self { settings, redis, cache, clients: Mutex::new(HashMap::new()) }
    }

    /// A configured source, checked.
    pub fn source(&self, name: &str) -> Result<&ImagerySource, AdapterError> {
        let source = self.settings.map.imagery.get(name).ok_or_else(|| {
            AdapterError::not_configured(format!(
                "no imagery source {} (HEIMDALL_MAP__IMAGERY)",
                py_repr(name)
            ))
        })?;
        check_source(name, source)?;
        Ok(source)
    }

    /// The first source that holds pictures (elevation sources are asked for by name). "First" is
    /// in key order here; Python keeps the order of the JSON in `HEIMDALL_MAP__IMAGERY`.
    pub fn default_source(&self) -> Result<String, AdapterError> {
        self.settings
            .map
            .imagery
            .iter()
            .find(|(_, s)| s.encoding == TileEncoding::Image)
            .map(|(name, _)| name.clone())
            .ok_or_else(|| {
                AdapterError::not_configured("no imagery source is configured (HEIMDALL_MAP__IMAGERY)")
            })
    }

    pub fn cached(&self, name: &str, z: i64, x: i64, y: i64) -> Result<Cached, MapError> {
        let source = self.source(name)?;
        self.cache.get(name, z, x, y, source.refresh_days * 86400.0)
    }

    /// The tile, from the cache or fetched now; `None` when the source has none there.
    pub async fn get(&self, name: &str, z: i64, x: i64, y: i64) -> Result<Option<Tile>, MapError> {
        let source = self.source(name)?.clone();
        if !valid_tile(z, x, y) || !(i64::from(source.min_zoom)..=i64::from(source.max_zoom)).contains(&z) {
            return Err(
                AdapterError::invalid_input(format!("tile {z}/{x}/{y} is outside source {name}")).into()
            );
        }
        let url = tile_url(&source, z, x, y);
        match self.cache.get(name, z, x, y, source.refresh_days * 86400.0)? {
            Cached::Absent => return Ok(None),
            Cached::Tile(hit) => return Ok(Some(Tile { url, ..hit })),
            Cached::Miss => {}
        }
        check_public_url(&url)?;
        let client = self.client(&source.route).await?;
        let mut limiter = RateLimiter::new(
            self.redis.clone(),
            &format!("tiles:{name}"),
            RateLimit { rate: source.rate, per_seconds: 1.0, burst: source.burst },
        )
        .with_max_wait(Duration::from_secs(30));
        match limiter.acquire().await {
            Ok(()) => {}
            Err(LimitError::Timeout(e)) => return Err(e.into()),
            Err(e) => return Err(MapError::Other(e.to_string())),
        }
        let resp = client
            .get(&url)
            .header("Accept", "image/avif,image/webp,image/png,image/jpeg;q=0.9")
            .send()
            .await
            .map_err(|e| {
                AdapterError::source_unavailable(format!("imagery {name}: {}", transport_error_name(&e)))
            })?;
        let status = resp.status().as_u16();
        let data = resp.bytes().await.map_err(|e| {
            AdapterError::source_unavailable(format!("imagery {name}: {}", transport_error_name(&e)))
        })?;
        if matches!(status, 204 | 404) {
            self.cache.put_absent(name, z, x, y)?;
            return Ok(None);
        }
        if status == 429 {
            return Err(AdapterError::rate_limited(format!("imagery {name}: HTTP 429"), None).into());
        }
        if status != 200 {
            return Err(AdapterError::source_unavailable(format!("imagery {name}: HTTP {status}")).into());
        }
        if data.len() as u64 > source.max_bytes {
            return Err(AdapterError::source_unavailable(format!(
                "imagery {name}: tile larger than {} bytes",
                source.max_bytes
            ))
            .into());
        }
        let Some(mime) = sniff_image(&data) else {
            return Err(AdapterError::source_unavailable(format!(
                "imagery {name}: answer is not a PNG, JPEG or WebP image"
            ))
            .into());
        };
        self.cache.put(name, z, x, y, &data)?;
        Ok(Some(Tile { data: data.to_vec(), mime, fetched_at: now(), url }))
    }

    async fn client(&self, route_name: &str) -> Result<Client, AdapterError> {
        let route = route_for(&self.settings, route_name)?;
        // Fail closed: never a direct fallback.
        ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await?;
        let mut clients = self.clients.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(c) = clients.get(route_name) {
            return Ok(c.clone());
        }
        let client = build_http_client(
            &route,
            &HttpClientOptions { timeout: Duration::from_secs(20), ..HttpClientOptions::default() },
        )?;
        clients.insert(route_name.to_owned(), client.clone());
        Ok(client)
    }

    /// Drops the clients (`aclose`).
    pub fn close(&self) {
        self.clients.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}
