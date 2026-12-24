//! Whether the map loads as it is looked at (13 §8.2), and the world map that installs itself.
//!
//! `map.stream` is the default; what the operator chose in Settings is kept beside the map's other
//! files, where the API writes it and the worker reads it before every fetch. A choice that can't be
//! read counts as "download only": nothing is asked for.

use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use futures::future::BoxFuture;
use heimdall_core::config::{ImagerySource, Settings, TileEncoding};
use serde::{Deserialize, Serialize};

use crate::MapError;
use crate::basemap::{FetchOptions, MapPaths, fetch_basemap};
use crate::extract::local_header;

/// The built-in satellite source's name. One of the same name in `map.imagery` takes its place.
pub const SATELLITE: &str = "satellite";

#[derive(Serialize, Deserialize)]
struct Choice {
    stream: bool,
}

fn choice_file(settings: &Settings) -> PathBuf {
    settings.map_dir().join("streaming.json")
}

fn failure_file(settings: &Settings) -> PathBuf {
    settings.map_dir().join("install-failed.txt")
}

/// Whether map areas may be fetched when they are looked at.
pub fn streaming(settings: &Settings) -> bool {
    match std::fs::read(choice_file(settings)) {
        Ok(raw) => serde_json::from_slice::<Choice>(&raw).is_ok_and(|c| c.stream),
        Err(e) if e.kind() == ErrorKind::NotFound => settings.map.stream,
        Err(_) => false,
    }
}

/// Keeps the operator's choice.
pub fn set_streaming(settings: &Settings, stream: bool) -> Result<(), MapError> {
    let dir = settings.map_dir();
    std::fs::create_dir_all(&dir)?;
    let mut tmp = tempfile::Builder::new().prefix(".part-").tempfile_in(&dir)?;
    let body = serde_json::to_vec(&Choice { stream }).map_err(|e| MapError::Other(e.to_string()))?;
    tmp.write_all(&body)?;
    tmp.persist(choice_file(settings)).map_err(|e| MapError::Io(e.error))?;
    Ok(())
}

/// The open satellite picture of the whole world: Sentinel-2, about 10 m a pixel, without clouds.
fn satellite(settings: &Settings) -> ImagerySource {
    ImagerySource {
        url: settings.map.satellite_url.clone(),
        title: "Satellite".to_owned(),
        attribution: "EOxCloudless https://cloudless.eox.at by EOX IT Services GmbH (Contains modified \
                      Copernicus Sentinel data 2025)"
            .to_owned(),
        min_zoom: 0,
        max_zoom: 14,
        route: settings.map.route.clone(),
        rate: 30.0,
        burst: 30,
        max_bytes: 2_000_000,
        // A year's picture doesn't change.
        refresh_days: 365.0,
        encoding: TileEncoding::Image,
        cover: true,
    }
}

/// The imagery source of that name: the operator's, or the built-in satellite while streaming.
pub fn imagery_source(settings: &Settings, name: &str) -> Option<ImagerySource> {
    if let Some(source) = settings.map.imagery.get(name) {
        return Some(source.clone());
    }
    (name == SATELLITE && !settings.map.satellite_url.is_empty() && streaming(settings))
        .then(|| satellite(settings))
}

/// Every imagery source, the built-in one last.
pub fn imagery_sources(settings: &Settings) -> Vec<(String, ImagerySource)> {
    let mut out: Vec<_> = settings.map.imagery.iter().map(|(n, s)| (n.clone(), s.clone())).collect();
    if !settings.map.imagery.contains_key(SATELLITE)
        && let Some(source) = imagery_source(settings, SATELLITE)
    {
        out.push((SATELLITE.to_owned(), source));
    }
    out
}

/// Whether a readable basemap is there.
pub fn installed(settings: &Settings) -> bool {
    local_header(&MapPaths::of(settings).basemap()).is_ok()
}

/// Why the last try to install the world map failed, until one works.
pub fn install_failure(settings: &Settings) -> Option<String> {
    if installed(settings) {
        return None;
    }
    std::fs::read_to_string(failure_file(settings)).ok()
}

/// Fetches the world map with its label fonts and sprites, if streaming is on and there is none.
/// `Ok(true)` when nothing is left to do. It says nothing about any place: it is the whole world.
///
/// Boxed, so that a worker task can hold it: rustc can't see through the fetch's borrows otherwise.
pub fn install_world(settings: &Settings) -> BoxFuture<'_, Result<bool, MapError>> {
    Box::pin(install(settings))
}

async fn install(settings: &Settings) -> Result<bool, MapError> {
    if installed(settings) {
        return Ok(true);
    }
    if !streaming(settings) {
        return Ok(false);
    }
    let say = |line: &str| tracing::info!(line, "map.install");
    match fetch_basemap(settings, &FetchOptions::default(), &say).await {
        Ok(_) => {
            let _ = std::fs::remove_file(failure_file(settings));
            Ok(true)
        }
        Err(e) => {
            std::fs::create_dir_all(settings.map_dir())?;
            std::fs::write(failure_file(settings), e.to_string())?;
            Err(e)
        }
    }
}
