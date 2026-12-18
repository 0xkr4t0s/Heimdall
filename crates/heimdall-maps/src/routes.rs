//! The map routes, ported from `api/routes/mapping.py`: the local basemap, its label assets and
//! cached imagery tiles (13 §8, MG.4).
//!
//! The UI makes no third-party requests (12 §10): MapLibre reads everything from here. The basemap
//! is a local PMTiles file served with range requests. Imagery tiles are served from the worker's
//! cache; on a miss the API asks the worker's tile service and waits for it, and never calls out
//! itself.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python router's `RequireOperator`), security headers and fallbacks. Paths are matched as
//! Starlette matches them, on the decoded path: a parameter that decodes to text holding `/` makes
//! the route not match (the fallback answers), and Python's `$` lets one final newline through.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use heimdall_core::config::{Settings, TileEncoding};
use heimdall_core::errors::AdapterError;
use heimdall_evidence::file_response::{FileResponse, internal_error};
use heimdall_evidence::pydantic::{Obj, float, list};
use heimdall_http::params::parse_float;
use heimdall_http::{IntRule, PathParams, Problem, Validator};
use heimdall_imaging::tilemath::valid_tile;
use regex::Regex;

use crate::basemap::{BasemapInfo, MapPaths, basemap_info};
use crate::pyjson::PyJson;
use crate::pystr::{match_dollar, py_repr};
use crate::tiles::{Cached, TileCache, check_source, source_name_ok};

/// Tiles and assets change rarely; the browser may keep them, never a shared cache.
pub const ASSET_CACHE: &str = "private, max-age=86400";
pub const TILE_CACHE: &str = "private, max-age=3600";

static SPRITE_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?P<flavor>[A-Za-z0-9_-]{1,64})(?P<retina>@2x)?\.(?P<ext>json|png)$")
        .unwrap_or_else(|_| unreachable!())
});
/// Starlette's `{glyph_range}.pbf`: the longest text before `.pbf`.
static GLYPH_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^(.+)\.pbf$").unwrap_or_else(|_| unreachable!()));

/// Why the worker didn't fetch a tile.
#[derive(Debug, Clone, PartialEq)]
pub enum TileRequestError {
    /// It didn't answer within the wait.
    Timeout,
    /// The tile service raised an adapter error (its message is shown).
    Adapter(AdapterError),
    /// Anything else the worker raised (logged by its class name only).
    Other(String),
}

/// Has the worker fetch and cache a tile (`TileRequester` in `jobs/queue.py`; the queue-backed one
/// comes with `heimdall-jobs`).
#[async_trait]
pub trait TileRequester: Send + Sync {
    /// `true` once the tile is cached, `false` when the source has no such tile.
    async fn request(
        &self,
        source: &str,
        z: i64,
        x: i64,
        y: i64,
        timeout: Duration,
    ) -> Result<bool, TileRequestError>;
}

/// What the routes need.
#[derive(Clone)]
pub struct MapsState {
    pub settings: Arc<Settings>,
    pub tiles: Arc<dyn TileRequester>,
}

/// The five routes, with their state applied (paths without `/api`).
pub fn router<S>(state: MapsState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/map/config", get(get_map_config))
        .route("/map/basemap.pmtiles", get(get_basemap))
        // `config` or `basemap.pmtiles` with one final newline, which Starlette's `$` still matches.
        .route("/map/{file}", get(get_map_file))
        .route("/map/fonts/{fontstack}/{file}", get(get_glyphs))
        .route("/map/sprites/{name}", get(get_sprite))
        .route("/map/tiles/{source}/{z}/{x}/{y}", get(get_tile))
        .with_state(state)
}

/// The catch-all's answer, for a path Starlette's route table wouldn't match.
async fn no_route(method: Method, OriginalUri(uri): OriginalUri) -> Response {
    heimdall_http::fallback::fallback(method, uri).await.into_response()
}

/// Whether Starlette's `[^/]+` for a parameter would fail on the decoded path: a `/` in it (from
/// `%2F`), or nothing at all (`//`; axum matches an empty segment, Starlette doesn't).
fn has_slash(path: &PathParams, names: &[&str]) -> bool {
    names.iter().any(|n| path.get(n).is_some_and(|v| v.contains('/') || v.is_empty()))
}

async fn get_map_file(
    state: State<MapsState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    path: PathParams,
) -> Response {
    match path.get("file") {
        Some("config\n") => get_map_config(state).await,
        Some("basemap.pmtiles\n") => get_basemap(state, headers).await,
        _ => no_route(method, uri).await,
    }
}

/// pydantic's `float` from what `json.loads` read (lax: numbers, numeric text, booleans).
fn lax_float(value: &PyJson) -> Option<f64> {
    let v = match value {
        PyJson::Float(f) => *f,
        PyJson::Int(digits) => digits.parse::<f64>().ok().filter(|f| f.is_finite())?,
        PyJson::Bool(b) => f64::from(u8::from(*b)),
        PyJson::Str(_) => parse_float(&value.as_text()?)?,
        _ => return None,
    };
    Some(v)
}

/// `str | None` from what `json.loads` read; `Err` where the response model would fail.
fn lax_opt_str(value: Option<&PyJson>) -> Result<Option<String>, ()> {
    match value {
        None => Ok(None),
        Some(v @ PyJson::Str(_)) => v.as_text().map(Some).ok_or(()),
        Some(_) => Err(()),
    }
}

fn json_str(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

fn basemap_out(info: &BasemapInfo) -> Result<String, ()> {
    let floats = |v: &[f64]| list(v.iter().map(|f| float(*f)));
    let detail = match &info.detail_bbox {
        None => "null".to_owned(),
        Some(items) => {
            let values: Option<Vec<f64>> = items.iter().map(lax_float).collect();
            floats(&values.ok_or(())?)
        }
    };
    let build = lax_opt_str(info.build.as_ref())?;
    let fetched_at = lax_opt_str(info.fetched_at.as_ref())?;
    Ok(Obj::new()
        .str("url", "/api/map/basemap.pmtiles")
        .int("min_zoom", i64::from(info.min_zoom))
        .int("max_zoom", i64::from(info.max_zoom))
        .raw("bounds", &floats(&info.bounds))
        .raw("center", &floats(&[info.center.0, info.center.1, f64::from(info.center.2)]))
        .raw("detail_bbox", &detail)
        .opt_str("build", build.as_deref())
        .opt_str("fetched_at", fetched_at.as_deref())
        .opt_str("glyphs", info.fonts.then_some("/api/map/fonts/{fontstack}/{range}.pbf"))
        .opt_str("sprite", (!info.sprites.is_empty()).then_some("/api/map/sprites/"))
        .raw("sprites", &list(info.sprites.iter().map(|s| json_str(s))))
        .finish())
}

fn json_response(body: String) -> Response {
    let mut res = Response::new(Body::from(body));
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    res
}

async fn get_map_config(State(state): State<MapsState>) -> Response {
    let paths = MapPaths::of(&state.settings);
    let info = match tokio::task::spawn_blocking(move || basemap_info(&paths)).await {
        Ok(Ok(info)) => info,
        Ok(Err(e)) => {
            tracing::error!(error = %e, "map.config_failed");
            return internal_error();
        }
        Err(_) => return internal_error(),
    };
    let basemap = match &info {
        None => "null".to_owned(),
        Some(info) => match basemap_out(info) {
            Ok(text) => text,
            Err(()) => {
                tracing::error!("map.config_invalid_manifest");
                return internal_error();
            }
        },
    };
    let mut imagery = Vec::new();
    for (name, source) in &state.settings.map.imagery {
        if source.encoding != TileEncoding::Image {
            continue; // elevation tiles (13 §6.3) are data for geo_terrain, not a map layer
        }
        if let Err(e) = check_source(name, source) {
            tracing::warn!(source = %name, error = %e, "map.imagery_misconfigured");
            continue;
        }
        imagery.push(
            Obj::new()
                .str("name", name)
                .str("title", if source.title.is_empty() { name } else { &source.title })
                .str("attribution", &source.attribution)
                .int("min_zoom", i64::from(source.min_zoom))
                .int("max_zoom", i64::from(source.max_zoom))
                .str("tiles", &format!("/api/map/tiles/{name}/{{z}}/{{x}}/{{y}}"))
                .finish(),
        );
    }
    let attribution = if info.is_some() { "© OpenStreetMap contributors · Protomaps" } else { "" };
    json_response(
        Obj::new()
            .raw("basemap", &basemap)
            .raw("imagery", &list(imagery))
            .str("attribution", attribution)
            .finish(),
    )
}

async fn get_basemap(State(state): State<MapsState>, headers: HeaderMap) -> Response {
    let path = MapPaths::of(&state.settings).basemap();
    if !path.is_file() {
        return Problem::new(404, "no basemap yet: run `heimdall map fetch-basemap`").into_response();
    }
    FileResponse {
        path,
        media_type: "application/octet-stream".to_owned(),
        filename: None,
        disposition: "inline",
        headers: vec![("Cache-Control", "private, no-cache".to_owned())],
    }
    .send(&headers)
    .await
}

async fn get_glyphs(
    State(state): State<MapsState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    path: PathParams,
) -> Response {
    if has_slash(&path, &["fontstack", "file"]) {
        return no_route(method, uri).await;
    }
    let file = path.get("file").unwrap_or_default();
    let Some(glyph_range) =
        match_dollar(&GLYPH_FILE, file).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned())
    else {
        return no_route(method, uri).await;
    };
    let fontstack = path.get("fontstack").unwrap_or_default().to_owned();
    let paths = MapPaths::of(&state.settings);
    let Some(file) = paths.glyph(&fontstack, &glyph_range) else {
        return Problem::new(404, "no such glyph range").into_response();
    };
    FileResponse {
        path: file,
        media_type: "application/x-protobuf".to_owned(),
        filename: None,
        disposition: "inline",
        headers: vec![("Cache-Control", ASSET_CACHE.to_owned())],
    }
    .send(&headers)
    .await
}

async fn get_sprite(
    State(state): State<MapsState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    path: PathParams,
) -> Response {
    if has_slash(&path, &["name"]) {
        return no_route(method, uri).await;
    }
    let name = path.get("name").unwrap_or_default();
    let paths = MapPaths::of(&state.settings);
    let file = match_dollar(&SPRITE_FILE, name).and_then(|m| {
        paths.sprite(m.name("flavor")?.as_str(), m.name("retina").is_some(), m.name("ext")?.as_str())
    });
    let Some(file) = file else {
        return Problem::new(404, "no such sprite").into_response();
    };
    let media = if name.ends_with(".json") { "application/json" } else { "image/png" };
    FileResponse {
        path: file,
        media_type: media.to_owned(),
        filename: None,
        disposition: "inline",
        headers: vec![("Cache-Control", ASSET_CACHE.to_owned())],
    }
    .send(&headers)
    .await
}

fn tile_response(status: StatusCode, data: Vec<u8>, mime: Option<&'static str>) -> Response {
    let len = data.len();
    let mut res = Response::new(Body::from(data));
    *res.status_mut() = status;
    let h = res.headers_mut();
    if status != StatusCode::NO_CONTENT {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }
    if let Some(mime) = mime {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(TILE_CACHE));
    res
}

async fn get_tile(
    State(state): State<MapsState>,
    method: Method,
    uri: OriginalUri,
    path: PathParams,
) -> Response {
    if has_slash(&path, &["source", "z", "x", "y"]) {
        return no_route(method, uri).await;
    }
    let mut v = Validator::new();
    let z = v.int(path.param("z"), IntRule::required().ge(0).le(24));
    let x = v.int(path.param("x"), IntRule::required().ge(0).le(1i64 << 24));
    let y = v.int(path.param("y"), IntRule::required().ge(0).le(1i64 << 24));
    if let Err(problem) = v.finish() {
        return problem.into_response();
    }
    let source = path.get("source").unwrap_or_default().to_owned();
    let cfg = if source_name_ok(&source) { state.settings.map.imagery.get(&source) } else { None };
    let Some(cfg) = cfg else {
        return Problem::new(404, format!("no imagery source {}", py_repr(&source))).into_response();
    };
    if !valid_tile(z, x, y) || !(i64::from(cfg.min_zoom)..=i64::from(cfg.max_zoom)).contains(&z) {
        return Problem::new(404, "tile outside the source's range").into_response();
    }
    let cache = TileCache::new(state.settings.map_dir().join("tiles"));
    let max_age = cfg.refresh_days * 86400.0;
    let read = |cache: TileCache, source: String| async move {
        tokio::task::spawn_blocking(move || cache.get(&source, z, x, y, max_age)).await
    };
    let mut hit = match read(cache.clone(), source.clone()).await {
        Ok(Ok(hit)) => hit,
        _ => return internal_error(),
    };
    if hit == Cached::Miss {
        let wait = Duration::try_from_secs_f64(state.settings.map.tile_wait_s).unwrap_or(Duration::ZERO);
        match state.tiles.request(&source, z, x, y, wait).await {
            Ok(_) => {}
            Err(TileRequestError::Timeout) => {
                return Problem::new(504, "the tile service did not answer in time").into_response();
            }
            Err(TileRequestError::Adapter(e)) => {
                return Problem::new(503, format!("imagery unavailable: {e}")).into_response();
            }
            Err(TileRequestError::Other(kind)) => {
                tracing::warn!(source = %source, z, error = %kind, "map.tile_failed");
                return Problem::new(503, "imagery unavailable").into_response();
            }
        }
        hit = match read(cache, source).await {
            Ok(Ok(hit)) => hit,
            _ => return internal_error(),
        };
    }
    match hit {
        Cached::Tile(tile) => tile_response(StatusCode::OK, tile.data, Some(tile.mime)),
        Cached::Absent | Cached::Miss => tile_response(StatusCode::NO_CONTENT, Vec::new(), None),
    }
}
