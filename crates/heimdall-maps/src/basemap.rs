//! The local basemap (13 §8), ported from `maps/basemap.py`: fetched once by
//! `heimdall map fetch-basemap`, served by the API.
//!
//! Everything lands under `Settings::map_dir()`:
//!
//! ```text
//! basemap.pmtiles                          the extract (world to a low zoom, an optional area to street level)
//! basemap.json                             what was fetched, from where, when, and the file's SHA-256
//! assets/fonts/<stack>/<range>.pbf         label glyphs for MapLibre
//! assets/sprites/<flavor>[@2x].json|png    icon sprites
//! tiles/<source>/<z>/<x>/<y>               the imagery cache (crate::tiles)
//! ```
//!
//! Downloads go through `heimdall-egress` on `map.route` and fail closed when the route is down.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use heimdall_core::config::Settings;
use heimdall_core::errors::AdapterError;
use heimdall_egress::{
    HttpClientOptions, ROUTE_CHECK_TIMEOUT, build_http_client, check_public_url, ensure_route_up, route_for,
};
use heimdall_imaging::tilemath::BBox;
use regex::Regex;
use reqwest::Client;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::MapError;
use crate::extract::{ExtractOptions, ExtractStats, RangeReader, extract, local_header};
use crate::pyjson::{LoadError, PyJson, loads_bytes, loads_str};
use crate::pystr::{match_dollar, py_int_digits, py_repr, py_strip};

pub const ASSET_MAX_BYTES: usize = 5_000_000;
pub const ASSET_CONCURRENCY: usize = 8;
pub const RETRIES: u32 = 4;
/// The first wait between retries; it doubles (1, 2, 4 s).
pub const RETRY_DELAY: Duration = Duration::from_secs(1);

/// Names the API accepts for font stacks and sprite flavours: letters, digits, spaces, `-` and `_`
/// (Python's `$` also lets one final newline through; see [`match_dollar`]).
static SAFE_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9 _-]{1,64}$"));
/// `\d` is Unicode's decimal digits here as in Python.
static GLYPH_RANGE: LazyLock<Regex> = LazyLock::new(|| re(r"^(\d{1,5})-(\d{1,5})$"));
static BUILD_KEY: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{8}\.pmtiles$"));

fn re(pattern: &str) -> Regex {
    // The patterns are constants that compile.
    Regex::new(pattern).unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| unreachable!()))
}

/// `SAFE_NAME.match(name)`.
pub fn safe_name(name: &str) -> bool {
    match_dollar(&SAFE_NAME, name).is_some()
}

/// Where the map's files live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapPaths {
    pub root: PathBuf,
}

impl MapPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn of(settings: &Settings) -> Self {
        Self::new(settings.map_dir())
    }

    pub fn basemap(&self) -> PathBuf {
        self.root.join("basemap.pmtiles")
    }

    pub fn manifest(&self) -> PathBuf {
        self.root.join("basemap.json")
    }

    pub fn fonts(&self) -> PathBuf {
        self.root.join("assets").join("fonts")
    }

    pub fn sprites(&self) -> PathBuf {
        self.root.join("assets").join("sprites")
    }

    pub fn tiles(&self) -> PathBuf {
        self.root.join("tiles")
    }

    /// The glyph file for the first font of a comma-separated stack that has it, or `None`.
    pub fn glyph(&self, fontstack: &str, glyph_range: &str) -> Option<PathBuf> {
        let m = match_dollar(&GLYPH_RANGE, glyph_range)?;
        let start = py_int_digits(m.get(1)?.as_str())?;
        let end = py_int_digits(m.get(2)?.as_str())?;
        if start % 256 != 0 || end != start + 255 {
            return None;
        }
        for name in fontstack.split(',').map(py_strip) {
            if safe_name(name) {
                let path = self.fonts().join(name).join(format!("{glyph_range}.pbf"));
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }

    pub fn sprite(&self, flavor: &str, retina: bool, ext: &str) -> Option<PathBuf> {
        if !safe_name(flavor) || !matches!(ext, "json" | "png") {
            return None;
        }
        let path = self.sprites().join(format!("{flavor}{}.{ext}", if retina { "@2x" } else { "" }));
        path.is_file().then_some(path)
    }
}

/// What the API's map config reads of the basemap. The manifest's values are as `json.loads` read
/// them; the route checks them as its response model does.
#[derive(Debug, Clone, PartialEq)]
pub struct BasemapInfo {
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub bounds: [f64; 4],
    /// lon, lat, zoom.
    pub center: (f64, f64, u8),
    /// A list of exactly four values in the manifest's `bbox`, else `None`.
    pub detail_bbox: Option<Vec<PyJson>>,
    pub build: Option<PyJson>,
    pub fetched_at: Option<PyJson>,
    pub fonts: bool,
    pub sprites: Vec<String>,
}

/// The manifest is JSON but not an object: Python's `manifest.get` raises `AttributeError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("'{0}' object has no attribute 'get'")]
pub struct ManifestNotObject(pub &'static str);

/// `basemap_info()`: `Ok(None)` without a readable basemap.
pub fn basemap_info(paths: &MapPaths) -> Result<Option<BasemapInfo>, ManifestNotObject> {
    if !paths.basemap().is_file() {
        return Ok(None);
    }
    let Ok(h) = local_header(&paths.basemap()) else { return Ok(None) };
    let mut manifest = PyJson::Object(Vec::new());
    if paths.manifest().is_file() {
        // `read_text()` then `json.loads`; a decode error is a `ValueError` too.
        manifest = match std::fs::read(paths.manifest()).ok().and_then(|b| String::from_utf8(b).ok()) {
            Some(text) => match loads_str(&text) {
                Ok(v) => v,
                Err(LoadError::Value(_)) => PyJson::Object(Vec::new()),
                // A RecursionError escapes Python's `except ValueError` and the route answers 500.
                Err(LoadError::Recursion) => return Err(ManifestNotObject("RecursionError")),
            },
            None => PyJson::Object(Vec::new()),
        };
    }
    let kind = match &manifest {
        PyJson::Object(_) => None,
        PyJson::List(_) => Some("list"),
        PyJson::Str(_) => Some("str"),
        PyJson::Int(_) => Some("int"),
        PyJson::Float(_) => Some("float"),
        PyJson::Bool(_) => Some("bool"),
        PyJson::Null => Some("NoneType"),
    };
    if let Some(kind) = kind {
        return Err(ManifestNotObject(kind));
    }
    let e7 = 1e7;
    let detail_bbox = match manifest.get("bbox") {
        Some(PyJson::List(items)) if items.len() == 4 => Some(items.clone()),
        _ => None,
    };
    let sprites = if paths.sprites().is_dir() { sprite_flavours(&paths.sprites()) } else { Vec::new() };
    let fonts = paths.fonts().is_dir()
        && std::fs::read_dir(paths.fonts()).map(|mut d| d.next().is_some()).unwrap_or(false);
    let opt = |key: &str| match manifest.get(key) {
        None | Some(PyJson::Null) => None,
        Some(v) => Some(v.clone()),
    };
    Ok(Some(BasemapInfo {
        min_zoom: h.min_zoom,
        max_zoom: h.max_zoom,
        bounds: [
            f64::from(h.min_lon_e7) / e7,
            f64::from(h.min_lat_e7) / e7,
            f64::from(h.max_lon_e7) / e7,
            f64::from(h.max_lat_e7) / e7,
        ],
        center: (f64::from(h.center_lon_e7) / e7, f64::from(h.center_lat_e7) / e7, h.center_zoom),
        detail_bbox,
        build: opt("build"),
        fetched_at: opt("fetched_at"),
        fonts,
        sprites,
    }))
}

/// `sorted(p.stem for p in sprites.glob("*.json") if "@" not in p.stem)`: pathlib's glob takes
/// hidden names and directories too.
fn sprite_flavours(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.ends_with(".json"))
        .map(|name| if name == ".json" { name } else { name[..name.len() - 5].to_owned() })
        .filter(|stem| !stem.contains('@'))
        .collect();
    out.sort();
    out
}

/// An answer read in full.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The name of the httpx exception a reqwest error stands for, as Python prints it in messages.
pub fn transport_error_name(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        if e.is_connect() { "ConnectTimeout" } else { "ReadTimeout" }
    } else if e.is_connect() {
        "ConnectError"
    } else if e.is_body() || e.is_decode() {
        "ReadError"
    } else {
        "RemoteProtocolError"
    }
}

async fn get_once(client: &Client, url: &str, headers: &[(&str, String)]) -> Result<Fetched, reqwest::Error> {
    let mut req = client.get(url);
    for (name, value) in headers {
        req = req.header(*name, value);
    }
    let resp = req.send().await?;
    let status = resp.status().as_u16();
    let body = resp.bytes().await?.to_vec();
    Ok(Fetched { status, body })
}

/// `_get()`: GET with retries on transport errors, 429 and 5xx (backoff 1, 2, 4 s).
pub async fn get(client: &Client, url: &str, headers: &[(&str, String)]) -> Result<Fetched, MapError> {
    get_with_delay(client, url, headers, RETRY_DELAY).await
}

/// [`get`] with another first wait (tests).
pub async fn get_with_delay(
    client: &Client,
    url: &str,
    headers: &[(&str, String)],
    first_delay: Duration,
) -> Result<Fetched, MapError> {
    let mut delay = first_delay;
    for attempt in 0..RETRIES {
        match get_once(client, url, headers).await {
            Err(e) => {
                if attempt == RETRIES - 1 {
                    return Err(AdapterError::source_unavailable(format!(
                        "{url}: {}",
                        transport_error_name(&e)
                    ))
                    .into());
                }
            }
            Ok(resp) => {
                if resp.status != 429 && resp.status < 500 {
                    return Ok(resp);
                }
                if attempt == RETRIES - 1 {
                    return Err(
                        AdapterError::source_unavailable(format!("{url}: HTTP {}", resp.status)).into()
                    );
                }
            }
        }
        tokio::time::sleep(delay).await;
        delay *= 2;
    }
    Err(MapError::Other("unreachable".to_owned()))
}

/// `HttpRangeReader`: a [`RangeReader`] over HTTP range requests through the given (egress) client.
pub struct HttpRangeReader {
    client: Client,
    url: String,
}

impl HttpRangeReader {
    pub fn new(client: Client, url: impl Into<String>) -> Self {
        Self { client, url: url.into() }
    }
}

#[async_trait]
impl RangeReader for HttpRangeReader {
    async fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>, MapError> {
        // Python's integers: `offset + length - 1` may be -1 for an empty read.
        let last = i128::from(offset) + i128::from(length) - 1;
        let resp = get(&self.client, &self.url, &[("Range", format!("bytes={offset}-{last}"))]).await?;
        match resp.status {
            206 => Ok(resp.body),
            200 => Err(MapError::Extract("the basemap server ignores range requests".to_owned())),
            status => Err(MapError::Extract(format!("basemap server answered HTTP {status}"))),
        }
    }
}

/// `latest_build()`: the newest build's file name from the Protomaps build list.
pub async fn latest_build(client: &Client, builds_url: &str) -> Result<String, MapError> {
    let resp = get(client, builds_url, &[]).await?;
    if resp.status != 200 {
        return Err(AdapterError::source_unavailable(format!("build list: HTTP {}", resp.status)).into());
    }
    pick_build(&resp.body)
}

/// The newest key of a build list's bytes (`resp.json()` then the filter and `max`).
pub fn pick_build(body: &[u8]) -> Result<String, MapError> {
    let builds = match loads_bytes(body) {
        Ok(v) => v,
        Err(LoadError::Value(_)) => return Err(MapError::Extract("build list is not JSON".to_owned())),
        Err(LoadError::Recursion) => {
            return Err(MapError::Other("RecursionError reading the build list".to_owned()));
        }
    };
    let items: Vec<PyJson> = match builds {
        PyJson::List(items) => items,
        // Iterating a dict or a str gives strings, never dicts.
        PyJson::Object(_) | PyJson::Str(_) => Vec::new(),
        other => {
            let kind = match other {
                PyJson::Int(_) => "int",
                PyJson::Float(_) => "float",
                PyJson::Bool(_) => "bool",
                _ => "NoneType",
            };
            return Err(MapError::Other(format!("TypeError: '{kind}' object is not iterable")));
        }
    };
    let keys = items.iter().filter_map(|b| match b {
        PyJson::Object(_) => match b.get("key") {
            Some(k @ PyJson::Str(_)) => k.as_text().filter(|t| BUILD_KEY.is_match(t)),
            _ => None,
        },
        _ => None,
    });
    keys.max().ok_or_else(|| MapError::Extract("build list names no builds".to_owned()))
}

/// `urllib.parse.quote(text)` with its default `safe="/"`.
fn quote(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What [`fetch_assets`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assets {
    pub fonts: Vec<String>,
    pub sprites: Vec<String>,
}

/// `fetch_assets()`: label glyphs (every 256-codepoint range of each stack) and sprites, replacing
/// the old set.
pub async fn fetch_assets(
    client: &Client,
    base_url: &str,
    paths: &MapPaths,
    fontstacks: &[String],
    sprites: &[String],
) -> Result<Assets, MapError> {
    let staging = paths.root.join("assets.part");
    let _ = std::fs::remove_dir_all(&staging);
    let base = base_url.trim_end_matches('/');
    // (url, destination, a glyph file?, the font or sprite name it adds)
    let mut jobs: Vec<(String, PathBuf, bool, String)> = Vec::new();
    for stack in fontstacks {
        if !safe_name(stack) {
            return Err(MapError::Value(format!("unsafe font stack name {}", py_repr(stack))));
        }
        for start in (0..65536).step_by(256) {
            let rng = format!("{start}-{}", start + 255);
            jobs.push((
                format!("{base}/fonts/{}/{rng}.pbf", quote(stack)),
                staging.join("fonts").join(stack).join(format!("{rng}.pbf")),
                true,
                stack.clone(),
            ));
        }
    }
    for flavor in sprites {
        if !safe_name(flavor) {
            return Err(MapError::Value(format!("unsafe sprite name {}", py_repr(flavor))));
        }
        for suffix in ["", "@2x"] {
            for ext in ["json", "png"] {
                let name = format!("{flavor}{suffix}.{ext}");
                let listed = ext == "json" && suffix.is_empty();
                jobs.push((
                    format!("{base}/sprites/v4/{name}"),
                    staging.join("sprites").join(&name),
                    false,
                    if listed { flavor.clone() } else { String::new() },
                ));
            }
        }
    }
    let results: Vec<Result<bool, MapError>> =
        stream::iter(jobs.clone().into_iter().map(|(url, dest, _, _)| async move {
            let resp = get(client, &url, &[]).await?;
            if resp.status == 404 {
                return Ok(false);
            }
            if resp.status != 200 {
                return Err(AdapterError::source_unavailable(format!("{url}: HTTP {}", resp.status)).into());
            }
            if resp.body.len() > ASSET_MAX_BYTES {
                return Err(MapError::Extract(format!("{url}: asset larger than {ASSET_MAX_BYTES} bytes")));
            }
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&dest, &resp.body).await?;
            Ok(true)
        }))
        .buffered(ASSET_CONCURRENCY)
        .collect()
        .await;
    let mut fonts = BTreeSet::new();
    let mut sprite_names = BTreeSet::new();
    for ((_, _, glyph, name), result) in jobs.iter().zip(results) {
        if result? {
            if *glyph {
                fonts.insert(name.clone());
            } else if !name.is_empty() && !name.contains('@') {
                sprite_names.insert(name.clone());
            }
        }
    }
    let target = paths.root.join("assets");
    let old = paths.root.join("assets.old");
    let _ = std::fs::remove_dir_all(&old);
    if target.exists() {
        std::fs::rename(&target, &old)?;
    }
    std::fs::create_dir_all(&staging)?;
    std::fs::rename(&staging, &target)?;
    let _ = std::fs::remove_dir_all(&old);
    Ok(Assets { fonts: fonts.into_iter().collect(), sprites: sprite_names.into_iter().collect() })
}

/// `sha256_file()`.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// The options of `fetch_basemap()`; `None` takes the setting.
#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub url: Option<String>,
    pub bbox: Option<BBox>,
    pub world_zoom: Option<u32>,
    pub max_zoom: Option<u32>,
    pub assets: bool,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self { url: None, bbox: None, world_zoom: None, max_zoom: None, assets: true }
    }
}

/// `fetch_basemap()`: the extract (and, with `assets`, glyphs and sprites) through the map's egress
/// route, which must be up; returns the manifest written to `basemap.json`.
pub async fn fetch_basemap(
    settings: &Settings,
    options: &FetchOptions,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<PyJson, MapError> {
    std::fs::create_dir_all(MapPaths::of(settings).root)?;
    let route = route_for(settings, &settings.map.route)?;
    ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await?;
    let client = build_http_client(
        &route,
        &HttpClientOptions { timeout: Duration::from_secs(120), ..HttpClientOptions::default() },
    )?;
    fetch_basemap_with_client(settings, &client, options, say).await
}

/// [`fetch_basemap`] with a client the caller built from `heimdall-egress`.
pub async fn fetch_basemap_with_client(
    settings: &Settings,
    client: &Client,
    options: &FetchOptions,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<PyJson, MapError> {
    let cfg = &settings.map;
    let paths = MapPaths::of(settings);
    std::fs::create_dir_all(&paths.root)?;
    let mut build: Option<String> = None;
    let url = match &options.url {
        Some(url) => url.clone(),
        None => {
            check_public_url(&cfg.builds_url)?;
            let b = latest_build(client, &cfg.builds_url).await?;
            let url = crate::urljoin::urljoin(&cfg.build_base_url, &b);
            say(&format!("newest Protomaps build: {b}"));
            build = Some(b);
            url
        }
    };
    check_public_url(&url)?;
    let bbox_list = bbox_list(options.bbox.as_ref());
    let extra = PyJson::object([(
        "heimdall",
        PyJson::object([("source", PyJson::str(&url)), ("bbox", bbox_list.clone())]),
    )]);
    let stats: ExtractStats = extract(
        &HttpRangeReader::new(client.clone(), url.clone()),
        &paths.basemap(),
        &ExtractOptions {
            world_zoom: options.world_zoom.unwrap_or(u32::from(cfg.world_zoom)),
            bbox: options.bbox,
            max_zoom: options.max_zoom.unwrap_or(u32::from(cfg.max_zoom)),
            max_tiles: cfg.max_tiles,
            extra_metadata: Some(extra),
        },
        say,
    )
    .await?;
    let header = stats.header.as_ref();
    let mut manifest = PyJson::object([
        ("source", PyJson::str(&url)),
        ("build", PyJson::str(build.as_deref().unwrap_or_else(|| url.rsplit('/').next().unwrap_or(&url)))),
        ("fetched_at", PyJson::str(&now_iso_seconds())),
        ("bbox", bbox_list),
        ("min_zoom", header.map_or(PyJson::Null, |h| PyJson::int(h.min_zoom))),
        ("max_zoom", header.map_or(PyJson::Null, |h| PyJson::int(h.max_zoom))),
        ("tiles", PyJson::int(stats.tiles)),
        ("bytes", PyJson::int(stats.bytes)),
        ("requests", PyJson::int(stats.requests)),
        ("sha256", PyJson::str(&sha256_file(&paths.basemap())?)),
    ]);
    if options.assets {
        check_public_url(&cfg.assets_url)?;
        say("fetching label fonts and sprites");
        let assets = fetch_assets(client, &cfg.assets_url, &paths, &cfg.fontstacks, &cfg.sprites).await?;
        let names = |v: &[String]| PyJson::List(v.iter().map(|s| PyJson::str(s)).collect());
        manifest.set(
            "assets",
            PyJson::object([("fonts", names(&assets.fonts)), ("sprites", names(&assets.sprites))]),
        );
    }
    std::fs::write(paths.manifest(), manifest.dumps(Some(2)))?;
    Ok(manifest)
}

/// `datetime.now(UTC).isoformat(timespec="seconds")`.
fn now_iso_seconds() -> String {
    let now = OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

fn bbox_list(bbox: Option<&BBox>) -> PyJson {
    match bbox {
        None => PyJson::Null,
        Some(b) => PyJson::List(vec![
            PyJson::Float(b.west),
            PyJson::Float(b.south),
            PyJson::Float(b.east),
            PyJson::Float(b.north),
        ]),
    }
}
