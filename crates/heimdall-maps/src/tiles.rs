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
//!
//! A source with `cover` (the built-in satellite is one) and the street map are never asked for one
//! tile: a miss fetches the tile's block and its decoys ([`crate::cover`], 13 §8.2), and keeps the
//! block when all of it came.

use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::stream::{self, StreamExt};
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
use tokio::sync::watch;

use crate::MapError;
use crate::basemap::transport_error_name;
use crate::cover::{Block, Moves, picture_block, shuffled, street_block};
use crate::decoys::Decoys;
use crate::flights::{Ended, Flights};
use crate::pystr::{match_dollar, py_repr};
use crate::streaming::{imagery_source, streaming};
use crate::streets::{STREET_MAX_ZOOM, STREET_MIME, STREET_MIN_ZOOM, STREETS, Street, Streets};

/// Tiles of a covered source fetched at once, and how many may fail before the rest is left.
const PICTURES_AT_ONCE: usize = 8;
const PICTURE_FAILURES: usize = 8;
/// The waits before a failed one is tried again, wanted or not.
const PICTURE_RETRIES: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(2)];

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

/// Fetches and caches imagery tiles and street areas. One per worker process; clients are kept per
/// egress route. `C` is the Redis connection the rate limit buckets live on.
pub struct TileService<C> {
    inner: Arc<Inner<C>>,
    pub cache: TileCache,
}

struct Inner<C> {
    settings: Settings,
    redis: C,
    cache: TileCache,
    clients: Mutex<HashMap<String, Client>>,
    streets: Streets,
    decoys: Decoys,
    flights: Flights,
}

/// What a tile of a covered source is waited for with.
enum Waiting {
    Tile(Option<Tile>),
    Flight(watch::Receiver<Ended>),
}

impl<C: ConnectionLike + Clone + Send + Sync + 'static> TileService<C> {
    pub fn new(settings: Settings, redis: C) -> Self {
        let cache = TileCache::new(settings.map_dir().join("tiles"));
        let inner = Inner {
            streets: Streets::new(settings.clone()),
            decoys: Decoys::of(&settings),
            settings,
            redis,
            cache: cache.clone(),
            clients: Mutex::default(),
            flights: Flights::default(),
        };
        Self { inner: Arc::new(inner), cache }
    }

    /// An imagery source, checked: one the operator configured or the built-in satellite.
    pub fn source(&self, name: &str) -> Result<ImagerySource, AdapterError> {
        let source = imagery_source(&self.inner.settings, name).ok_or_else(|| {
            AdapterError::not_configured(format!(
                "no imagery source {} (HEIMDALL_MAP__IMAGERY)",
                py_repr(name)
            ))
        })?;
        check_source(name, &source)?;
        Ok(source)
    }

    /// The first configured source that holds pictures (elevation sources and the built-in satellite
    /// are asked for by name). "First" is in key order here; Python keeps the order of the JSON in
    /// `HEIMDALL_MAP__IMAGERY`.
    pub fn default_source(&self) -> Result<String, AdapterError> {
        self.inner
            .settings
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

    /// The tile, from the cache or fetched now; `None` when the source has none there. For a covered
    /// source this waits for the whole block and its decoys.
    pub async fn get(&self, name: &str, z: i64, x: i64, y: i64) -> Result<Option<Tile>, MapError> {
        let mut ended = match self.begin(name, z, x, y).await? {
            Waiting::Tile(tile) => return Ok(tile),
            Waiting::Flight(ended) => ended,
        };
        let end = ended.wait_for(Option::is_some).await.map(|end| end.clone());
        match end {
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(_) => {}
            Err(_) => return Err(MapError::Other("the fetch of a map area stopped".to_owned())),
        }
        self.inner
            .kept(name, z, x, y)?
            .ok_or_else(|| AdapterError::source_unavailable(format!("{name}: the tile did not come")).into())
    }

    /// For the API's tile requests: a covered source's block and decoys are begun and not waited
    /// for (`None` until the tile is cached), so a slow area holds no slot of the worker.
    pub async fn request(&self, name: &str, z: i64, x: i64, y: i64) -> Result<Option<Tile>, MapError> {
        match self.begin(name, z, x, y).await? {
            Waiting::Tile(tile) => Ok(tile),
            Waiting::Flight(_) => Ok(None),
        }
    }

    async fn begin(&self, name: &str, z: i64, x: i64, y: i64) -> Result<Waiting, MapError> {
        let inner = self.inner.clone();
        if name == STREETS {
            if !streaming(&inner.settings) {
                return Err(AdapterError::not_configured("the map is set to download only").into());
            }
            if !valid_tile(z, x, y) || !(STREET_MIN_ZOOM..=STREET_MAX_ZOOM).contains(&z) {
                return Err(AdapterError::invalid_input("bad tile address").into());
            }
            if let Some(kept) = inner.kept(name, z, x, y)? {
                return Ok(Waiting::Tile(kept));
            }
            let block = street_block(z, x, y);
            return Ok(Waiting::Flight(self.inner.flights.join(
                &flight_key(name, z, block),
                move || async move {
                    let client = inner.client(&inner.settings.map.route, Duration::from_secs(120)).await?;
                    let moves = inner.moves(block).await?;
                    inner.streets.fetch(&client, z, block, &moves).await
                },
            )?));
        }
        let source = self.source(name)?;
        if !valid_tile(z, x, y) || !(i64::from(source.min_zoom)..=i64::from(source.max_zoom)).contains(&z) {
            return Err(
                AdapterError::invalid_input(format!("tile {z}/{x}/{y} is outside source {name}")).into()
            );
        }
        if !source.cover {
            return Ok(Waiting::Tile(inner.fetch(name, &source, z, x, y).await?));
        }
        if let Some(kept) = inner.kept(name, z, x, y)? {
            return Ok(Waiting::Tile(kept));
        }
        let block = picture_block(z, x, y);
        let key = flight_key(name, z, block);
        let name = name.to_owned();
        Ok(Waiting::Flight(
            self.inner
                .flights
                .join(&key, move || async move { inner.fetch_pictures(&name, &source, z, block).await })?,
        ))
    }

    /// Drops the clients (`aclose`).
    pub fn close(&self) {
        self.inner.clients.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

fn flight_key(name: &str, z: i64, block: Block) -> String {
    format!("{name}/{z}/{}/{}", block.x, block.y)
}

impl<C: ConnectionLike + Clone + Send + Sync + 'static> Inner<C> {
    /// A covered source's tile, if it is on disk: `Some(None)` when the source has none there.
    fn kept(&self, name: &str, z: i64, x: i64, y: i64) -> Result<Option<Option<Tile>>, MapError> {
        if name == STREETS {
            return Ok(match self.streets.cache.get(z, x, y, self.streets.max_age_s())? {
                Street::Kept { data, stale: false } => Some(data.map(|data| Tile {
                    data,
                    mime: STREET_MIME,
                    fetched_at: now(),
                    url: String::new(),
                })),
                _ => None,
            });
        }
        let Some(source) = imagery_source(&self.settings, name) else { return Ok(None) };
        Ok(match self.cache.get(name, z, x, y, source.refresh_days * 86400.0)? {
            Cached::Tile(hit) => Some(Some(Tile { url: tile_url(&source, z, x, y), ..hit })),
            Cached::Absent => Some(None),
            Cached::Miss => None,
        })
    }

    /// The decoys of a block; a larger one has none.
    async fn moves(&self, block: Block) -> Result<Moves, AdapterError> {
        let failed = |e: String| AdapterError::source_unavailable(format!("map decoys: {e}"));
        let Some(square) = block.square() else { return Err(failed("none for so large an area".to_owned())) };
        let decoys = self.decoys.clone();
        tokio::task::spawn_blocking(move || decoys.moves(square))
            .await
            .map_err(|e| failed(e.to_string()))?
            .map_err(|e| failed(e.to_string()))
    }

    /// Every tile of the block and its decoys, all mixed and whatever is cached. The block is kept
    /// once all of them came. One that fails, wanted or not, fails them all, and the next try asks
    /// for all again.
    async fn fetch_pictures(
        &self,
        name: &str,
        source: &ImagerySource,
        z: i64,
        block: Block,
    ) -> Result<(), AdapterError> {
        let client = &self.client(&source.route, Duration::from_secs(20)).await?;
        let blocks = match block.square() {
            Some(_) => block.with_decoys(&self.moves(block).await?),
            None => vec![block],
        };
        let tiles = shuffled(blocks.into_iter().flat_map(|b| b.tiles(z).map(move |tile| (b, tile))));
        let mut fetches = stream::iter(tiles.into_iter().map(|(b, tile)| async move {
            let mut result = self.download(client, name, source, tile).await;
            for wait in PICTURE_RETRIES {
                if result.is_ok() {
                    break;
                }
                tokio::time::sleep(wait).await;
                result = self.download(client, name, source, tile).await;
            }
            result.map(|picture| (b == block).then_some((tile, picture)))
        }))
        .buffer_unordered(PICTURES_AT_ONCE);
        let as_adapter = |e: MapError| match e {
            MapError::Adapter(e) => e,
            e => AdapterError::source_unavailable(format!("imagery {name}: {e}")),
        };
        let mut wanted = Vec::new();
        let mut first_error = None;
        let mut failed = 0;
        while let Some(result) = fetches.next().await {
            match result {
                Ok(tile) => wanted.extend(tile),
                Err(e) => {
                    failed += 1;
                    first_error.get_or_insert(as_adapter(e));
                    // The server is refusing or gone; the tiles are mixed, so stopping tells it nothing.
                    if failed >= PICTURE_FAILURES {
                        break;
                    }
                }
            }
        }
        if let Some(e) = first_error {
            return Err(e);
        }
        for ((z, x, y), picture) in wanted {
            self.keep(name, z, x, y, picture.as_ref().map(|(data, _)| data.as_slice()))
                .map_err(as_adapter)?;
        }
        Ok(())
    }

    fn keep(&self, name: &str, z: i64, x: i64, y: i64, data: Option<&[u8]>) -> Result<(), MapError> {
        match data {
            Some(data) => self.cache.put(name, z, x, y, data),
            None => self.cache.put_absent(name, z, x, y),
        }
    }

    /// One tile, from the cache or the source.
    async fn fetch(
        &self,
        name: &str,
        source: &ImagerySource,
        z: i64,
        x: i64,
        y: i64,
    ) -> Result<Option<Tile>, MapError> {
        let url = tile_url(source, z, x, y);
        match self.cache.get(name, z, x, y, source.refresh_days * 86400.0)? {
            Cached::Absent => return Ok(None),
            Cached::Tile(hit) => return Ok(Some(Tile { url, ..hit })),
            Cached::Miss => {}
        }
        check_public_url(&url)?;
        let client = self.client(&source.route, Duration::from_secs(20)).await?;
        let picture = self.download(&client, name, source, (z, x, y)).await?;
        self.keep(name, z, x, y, picture.as_ref().map(|(data, _)| data.as_slice()))?;
        Ok(picture.map(|(data, mime)| Tile { data, mime, fetched_at: now(), url }))
    }

    /// One tile from the source, in its turn: the image and its type, or `None` when there is none.
    async fn download(
        &self,
        client: &Client,
        name: &str,
        source: &ImagerySource,
        (z, x, y): (i64, i64, i64),
    ) -> Result<Option<(Vec<u8>, &'static str)>, MapError> {
        let url = &tile_url(source, z, x, y);
        check_public_url(url)?;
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
            .get(url)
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
        Ok(Some((data.to_vec(), mime)))
    }

    async fn client(&self, route_name: &str, timeout: Duration) -> Result<Client, AdapterError> {
        let route = route_for(&self.settings, route_name)?;
        // Fail closed: never a direct fallback.
        ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await?;
        let mut clients = self.clients.lock().unwrap_or_else(|p| p.into_inner());
        let key = format!("{route_name}/{}", timeout.as_secs());
        if let Some(c) = clients.get(&key) {
            return Ok(c.clone());
        }
        let client =
            build_http_client(&route, &HttpClientOptions { timeout, ..HttpClientOptions::default() })?;
        clients.insert(key, client.clone());
        Ok(client)
    }
}
