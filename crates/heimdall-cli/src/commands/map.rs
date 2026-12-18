//! `heimdall map fetch-basemap` and `heimdall map info` (13 §8).

use heimdall_core::config::Settings;
use heimdall_imaging::tilemath::BBox;
use heimdall_maps::MapError;
use heimdall_maps::basemap::{FetchOptions, MapPaths, basemap_info, fetch_basemap as fetch};
use heimdall_maps::pyfmt::{grouped, grouped_1dp};
use heimdall_maps::pyjson::PyJson;

use super::settings;
use crate::pyout::{py_str, repr, truthy};
use crate::{CliError, Console, FetchBasemapArgs};

/// `heimdall map fetch-basemap`: progress lines as the fetch goes, then a summary of the manifest.
pub async fn fetch_basemap(
    args: FetchBasemapArgs,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    let bbox = match args.bbox.as_deref().filter(|b| !b.is_empty()) {
        Some(text) => Some(BBox::parse(text).map_err(|e| CliError::usage_for("--bbox", e.0))?),
        None => None,
    };
    let settings = settings(environ)?;
    let options = FetchOptions {
        url: args.url.filter(|u| !u.is_empty()),
        bbox,
        world_zoom: args.world_zoom,
        max_zoom: args.max_zoom,
        assets: !args.no_assets || args.assets,
    };
    // Progress is printed as it comes; the closure can't borrow the console, so it collects into a
    // channel that this task drains while the fetch runs.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let say = move |line: &str| {
        let _ = tx.send(line.to_owned());
    };
    let fetching = fetch(&settings, &options, &say);
    tokio::pin!(fetching);
    let result = loop {
        tokio::select! {
            biased;
            Some(line) = rx.recv() => console.echo(&line)?,
            result = &mut fetching => break result,
        }
    };
    while let Ok(line) = rx.try_recv() {
        console.echo(&line)?;
    }
    let manifest = match result {
        Ok(manifest) => manifest,
        Err(e @ (MapError::Adapter(_) | MapError::Extract(_))) => {
            console.echo_err(&format!("failed: {e}"))?;
            return Ok(1);
        }
        Err(e) => return Err(CliError::failed(e)),
    };
    console.echo(&summary(&manifest))?;
    Ok(0)
}

/// `f"basemap {build}: {tiles:,} tiles, {bytes / 1e6:,.1f} MB, z{min}-{max}, sha256 {sha[:16]}…"`.
pub fn summary(manifest: &PyJson) -> String {
    let get = |key: &str| manifest.get(key).cloned().unwrap_or(PyJson::Null);
    let tiles = match get("tiles") {
        PyJson::Int(digits) => digits.parse::<u64>().map_or(digits, grouped),
        other => py_str(&other),
    };
    let megabytes = match get("bytes") {
        PyJson::Int(digits) => digits.parse::<f64>().map_or(digits, |b| grouped_1dp(b / 1e6)),
        PyJson::Float(b) => grouped_1dp(b / 1e6),
        other => py_str(&other),
    };
    let sha: String = py_str(&get("sha256")).chars().take(16).collect();
    format!(
        "basemap {}: {tiles} tiles, {megabytes} MB, z{}-{}, sha256 {sha}…",
        py_str(&get("build")),
        py_str(&get("min_zoom")),
        py_str(&get("max_zoom")),
    )
}

/// `heimdall map info`. Imagery sources come in name order (the settings keep them sorted; Python
/// kept the order they were configured in).
pub fn info(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    match basemap_info(&MapPaths::of(settings)).map_err(CliError::failed)? {
        None => console.echo(&format!(
            "no basemap in {}: run `heimdall map fetch-basemap`",
            settings.map_dir().display()
        ))?,
        Some(info) => {
            let or = |value: &Option<PyJson>, fallback: &str| match value {
                Some(v) if truthy(v) => py_str(v),
                _ => fallback.to_owned(),
            };
            // `BasemapInfo` holds the four values as a tuple.
            let detail = info.detail_bbox.as_ref().map_or_else(
                || "none".to_owned(),
                |b| format!("({})", b.iter().map(repr).collect::<Vec<_>>().join(", ")),
            );
            let sprites = if info.sprites.is_empty() { "none".to_owned() } else { info.sprites.join(", ") };
            console.echo(&format!(
                "basemap {} fetched {}: z{}-{}, detail {detail}, fonts {}, sprites {sprites}",
                or(&info.build, "?"),
                or(&info.fetched_at, "?"),
                info.min_zoom,
                info.max_zoom,
                if info.fonts { "yes" } else { "no" },
            ))?;
        }
    }
    for (name, source) in &settings.map.imagery {
        console.echo(&format!(
            "imagery {name}: z{}-{} via route {}",
            source.min_zoom, source.max_zoom, source.route
        ))?;
    }
    Ok(0)
}
