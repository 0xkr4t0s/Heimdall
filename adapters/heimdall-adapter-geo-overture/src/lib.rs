//! `geo_overture` (U3, GEO-029, ADR-0051): map features of one kind near others over a whole country,
//! from the public Overture Maps files.
//!
//! The geolocation agent and the operator use it for questions such as "rail bridges over 100 m that
//! cross a river in Germany", which `geo_overpass` can't answer over more than a small area. There is
//! no account and no database: the files lie on a public bucket, sorted by place, and a run reads only
//! the parts it needs, by range request ([`source`], [`table`]). What it asks for tells the source
//! which region is of interest, not why.
//!
//! The input is a `near_feature` constraint, in OpenStreetMap tags ([`tags`]), with a country, a box or
//! a polygon. Each hit is a run result: a place on the feature with the others near it, their
//! distances, and links to OpenStreetMap. One GeoJSON file with all of them, the area searched and the
//! data's release and file versions is the evidence, and what the solver reads. Nothing is written to
//! the graph.

mod country;
pub mod input;
pub mod region;
pub mod search;
pub mod shape;
pub mod source;
pub mod table;
pub mod tags;
pub mod tree;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, RunContext, RunSummary, cancelled, emit_result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use input::{OvertureInput, Place};
use region::Region;
use search::{Answer, Filter, Hit, Label, Question};
use source::{Cache, Source, blocking, megabytes, trim};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_overture's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoOverture {
    GeoOverture
}

/// Shown with the data wherever it goes.
pub const ATTRIBUTION: &str = "© OpenStreetMap contributors, Overture Maps Foundation";

/// A feature near a hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NearFeature {
    /// The tags asked for, such as `waterway=river`.
    pub asked: String,
    pub name: Option<String>,
    /// What Overture calls it.
    pub feature: Option<String>,
    pub distance_m: f64,
    pub lat: f64,
    pub lon: f64,
    pub url: Option<String>,
}

/// One place where the features asked for are together: the adapter's result type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OvertureHit {
    pub rank: usize,
    pub lat: f64,
    pub lon: f64,
    /// The feature's `distance_m`: where around the hit the picture may be.
    pub radius_m: f64,
    pub name: Option<String>,
    /// Overture's table and kind, such as `segment: standard_gauge`.
    pub feature: String,
    /// A line's length, or an area's longest side.
    pub length_m: Option<f64>,
    pub near: Vec<NearFeature>,
    /// Other matches at the same place, such as a second track.
    pub also: usize,
    /// The feature on openstreetmap.org, where it comes from there.
    pub url: Option<String>,
}

/// A config value as a whole number (an environment override arrives as text).
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .ok_or_else(|| AdapterError::not_configured(format!("geo_overture: {key} is not a whole number")))
}

fn config_text<'a>(ctx: &'a dyn RunContext, key: &str) -> &'a str {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

fn tag_text(tags: &std::collections::BTreeMap<String, Option<String>>) -> String {
    let one = |(k, v): (&String, &Option<String>)| format!("{k}={}", v.as_deref().unwrap_or("*"));
    tags.iter().map(one).collect::<Vec<_>>().join(", ")
}

fn rounded(v: f64, digits: i32) -> f64 {
    let by = 10_f64.powi(digits);
    (v * by).round() / by
}

fn osm_url(label: &Label) -> Option<String> {
    label.osm.as_ref().map(|id| format!("https://www.openstreetmap.org/{id}"))
}

fn result_of(rank: usize, hit: &Hit, input: &OvertureInput) -> OvertureHit {
    let near = hit.beside.iter().map(|b| NearFeature {
        asked: tag_text(&input.constraint.co_occurs[b.filter].tags),
        name: b.label.name.clone(),
        feature: b.label.kind.clone(),
        distance_m: rounded(b.distance_m, 1),
        lat: rounded(b.at[1], 7),
        lon: rounded(b.at[0], 7),
        url: osm_url(&b.label),
    });
    let kind = hit.label.kind.as_ref().map(|k| format!(": {k}")).unwrap_or_default();
    OvertureHit {
        rank,
        lat: rounded(hit.at[1], 7),
        lon: rounded(hit.at[0], 7),
        radius_m: input.constraint.distance_m,
        name: hit.label.name.clone(),
        feature: format!("{}{kind}", hit.label.table),
        length_m: hit.length_m.map(|m| rounded(m, 1)),
        near: near.collect(),
        also: hit.also,
        url: osm_url(&hit.label),
    }
}

/// The evidence: every place found as GeoJSON, with what was searched and from which data.
fn evidence(
    input: &OvertureInput,
    question: &Searched,
    answer: &Answer,
    hits: &[OvertureHit],
) -> Result<Value, AdapterError> {
    let point =
        |p: shape::Point| json!({"type": "Point", "coordinates": [rounded(p[0], 7), rounded(p[1], 7)]});
    let mut features = Vec::new();
    for (found, hit) in answer.hits.iter().zip(hits) {
        features.push(json!({"type": "Feature", "geometry": point(found.at), "properties": hit}));
        for spot in found.spots.iter().filter(|s| **s != found.at) {
            features
                .push(json!({"type": "Feature", "geometry": point(*spot), "properties": {"rank": hit.rank}}));
        }
    }
    for spot in &answer.more {
        features.push(json!({"type": "Feature", "geometry": point(*spot), "properties": {}}));
    }
    features.truncate(search::MAX_SPOTS);
    let searched = question.region.area().map_err(AdapterError::parse_error)?;
    Ok(json!({
        "type": "FeatureCollection",
        "features": features,
        "search": {
            "constraint": {"kind": "near_feature", "value": input.constraint},
            "country": question.country,
            "min_length_m": input.min_length_m,
            "searched": searched,
            "complete": question.complete && answer.whole,
            "hits": answer.total,
        },
        "source": {
            "name": "Overture Maps",
            "release": question.release,
            "attribution": ATTRIBUTION,
            "files": question.files,
        },
    }))
}

/// What the evidence says about a run beside its hits.
struct Searched {
    region: Region,
    country: Option<String>,
    release: String,
    /// Whether the data and the question allow a full answer.
    complete: bool,
    files: Value,
}

/// Brings the cache back within its bound; a failure costs only disk space.
async fn tidy(ctx: &dyn RunContext, dir: std::path::PathBuf, most: u64) {
    if let Err(e) = blocking(move || trim(&dir, most)).await {
        ctx.log().info("overture.trim_failed", &[("reason", json!(e.kind().to_string()))]);
    }
}

async fn search(ctx: &dyn RunContext, input: &OvertureInput) -> Result<RunSummary, AdapterError> {
    let constraint = &input.constraint;
    let refused = |e| AdapterError::invalid_input(e);
    let mut filters = vec![Filter {
        routes: tags::routes(&constraint.tags).map_err(refused)?,
        within_m: constraint.distance_m,
    }];
    let mut complete = input.min_length_m.is_none() && tags::complete(&constraint.tags, &filters[0].routes);
    for other in &constraint.co_occurs {
        let routes = tags::routes(&other.tags).map_err(refused)?;
        complete &= tags::complete(&other.tags, &routes);
        filters.push(Filter { routes, within_m: other.distance_m });
    }

    let cache_most = config_int(ctx, "cache_mb")?.saturating_mul(1_000_000);
    let cache = if cache_most > 0 { Some(ctx.cache_dir()?) } else { None };
    if let Some(dir) = cache.clone() {
        // A run that was cancelled or killed left its parts behind.
        tidy(ctx, dir, cache_most).await;
    }
    let keep = cache.clone().map(|dir| Cache { dir, most: cache_most });
    let most = config_int(ctx, "max_read_mb")?.saturating_mul(1_000_000);
    let endpoint = config_text(ctx, "endpoint");
    let source = Source::new(ctx, endpoint, keep, most);
    let release = match config_text(ctx, "release") {
        "" => source.newest().await?,
        fixed => fixed.to_owned(),
    };
    ctx.progress(1.0, &format!("Overture release {release}")).await?;
    let (region, country) = match &input.place {
        Place::Country(code) => (country::outline(&source, &release, code).await?, Some(code.clone())),
        Place::Bbox(b) => (Region::of_box(*b).ok_or_else(|| refused("the box is empty".into()))?, None),
        Place::Polygon(area) => {
            (Region::of_area(area).ok_or_else(|| refused("the polygon has no area".into()))?, None)
        }
    };
    let area_km2 = region.area_km2();
    let question = Question {
        release: release.clone(),
        filters,
        region: Region::new(region.polygons.clone()).ok_or_else(|| refused("nothing to search".into()))?,
        min_length_m: input.min_length_m,
        piece_m: (constraint.distance_m / 2.0).clamp(25.0, 500.0),
        max_results: usize::try_from(input.max_results).unwrap_or(0),
    };
    let answer = search::run(ctx, &source, question).await;
    if let Some(dir) = cache {
        // Also after a failure: what it read helps the next try, within the same bounds.
        tidy(ctx, dir, cache_most).await;
    }
    let answer = answer?;

    let (files, total) = source.used();
    let files = files.iter().map(|(key, bytes)| json!({"url": source.url(key), "bytes_read": bytes}));
    let searched = Searched { region, country, release: release.clone(), complete, files: files.collect() };
    let hits: Vec<OvertureHit> =
        answer.hits.iter().enumerate().map(|(i, h)| result_of(i + 1, h, input)).collect();
    let body = evidence(input, &searched, &answer, &hits)?;
    let full = body["search"]["complete"] == json!(true);
    let mut transform = Map::new();
    transform.insert("op".to_owned(), json!("overture_search"));
    transform.insert("release".to_owned(), json!(release));
    transform.insert("bytes_read".to_owned(), json!(total));
    transform.insert("search".to_owned(), body["search"].clone());
    if let Some(search) = transform.get_mut("search").and_then(Value::as_object_mut) {
        search.remove("searched"); // an outline of thousands of points; it's in the file
    }
    let options = CaptureOptions {
        mime: Some("application/geo+json".to_owned()),
        origin: Some("api".to_owned()),
        source_url: Some(source.url(&format!("release/{release}/"))),
        original_name: Some("overture_hits.geojson".to_owned()),
        transform: Some(transform),
        ..CaptureOptions::default()
    };
    ctx.capture(body.to_string().into_bytes().into(), options).await?;
    for hit in &hits {
        emit_result(ctx, hit).await?;
    }

    let mut message = format!("{} {}", answer.total, if answer.total == 1 { "hit" } else { "hits" });
    if hits.len() < answer.total {
        message += &format!(", best {} listed", hits.len());
    }
    message +=
        &format!(" over {area_km2:.0} km²; Overture {release}, {} MB of map files read", megabytes(total));
    if !full {
        message += "; not a full list, so it can't rule a place out";
    }
    for note in &answer.notes {
        message += &format!("; {note}");
    }
    ctx.progress(100.0, &format!("{} hits", answer.total)).await?;
    Ok(RunSummary {
        message,
        results: i64::try_from(hits.len()).unwrap_or(i64::MAX),
        evidence: 1,
        tool_version: None,
    })
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoOverture;

#[async_trait]
impl Adapter for GeoOverture {
    type Input = OvertureInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: OvertureInput) -> Result<RunSummary, AdapterError> {
        tokio::select! {
            done = search(ctx, &input) => done,
            () = ctx.cancelled().wait() => Err(cancelled()),
        }
    }
}
