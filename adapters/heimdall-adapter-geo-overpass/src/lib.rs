//! `geo_overpass` (GEO-015, card A13): OpenStreetMap features that match a `near_feature`
//! constraint, from an Overpass API instance. Port of `backend/heimdall/adapters/geo_overpass/`.
//!
//! The geolocation agent and the operator use it to turn "a church within 200 m of a river and a
//! rail line" into places on the map (13 §6). The input is the constraint as the workbench stores it
//! and a search area: a `[west, south, east, north]` box or a polygon (its outer ring; Overpass takes
//! no holes). An area bigger than `max_area_km2` is refused before any request, so the agent narrows
//! the candidate space first.
//!
//! The query ([`query::build_query`]) is captured as evidence before it is sent, and the answer
//! after it arrives; each hit is a run result (a point with the feature's tags and the constraint's
//! radius) and nothing is written to the graph. At most `max_results` hits are returned; the summary
//! says when there were more.
//!
//! Overpass reports a query it gave up on (timeout, memory) with HTTP 200 and a `remark`; that ends
//! the run with `InvalidInput`, since retrying the same query would fail the same way.

pub mod input;
pub mod parse;
pub mod query;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result, pyjson, pystr,
};
use heimdall_geoint_types::lax;
use regex::Regex;
use serde_json::{Map, Value, json};

pub use input::OverpassInput;
pub use parse::{OverpassAnswer, OverpassHit, ParseFail, parse_answer};
pub use query::{Area, bbox_ring, build_query, ring_area_km2};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_overpass's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoOverpass {
    GeoOverpass
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoOverpass;

// ---------- config ----------

fn config<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a Value, AdapterError> {
    ctx.config()
        .get(key)
        .ok_or_else(|| AdapterError::not_configured(format!("geo_overpass: config {key} is missing")))
}

/// `float(ctx.config[key])`.
fn config_float(ctx: &dyn RunContext, key: &str) -> Result<f64, AdapterError> {
    let value = config(ctx, key)?;
    let parsed = match value {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(_) => lax::float(value).ok(),
        _ => None,
    };
    parsed.ok_or_else(|| AdapterError::not_configured(format!("geo_overpass: config {key} is not a number")))
}

/// `int(ctx.config[key])`.
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<i64, AdapterError> {
    let value = config(ctx, key)?;
    #[allow(clippy::cast_possible_truncation)] // `int(float)` truncates
    let parsed = match value {
        Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64))
        }
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => pystr::strip(s).replace('_', "").parse::<i64>().ok(),
        _ => None,
    };
    parsed
        .ok_or_else(|| AdapterError::not_configured(format!("geo_overpass: config {key} is not an integer")))
}

/// `str(ctx.config[key])`.
fn config_str(ctx: &dyn RunContext, key: &str) -> Result<String, AdapterError> {
    Ok(match config(ctx, key)? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

// ---------- text ----------

/// `f"{x:,.0f}"`: rounded half to even (on the exact value, as both languages round), thousands
/// separated by commas.
pub fn thousands(x: f64) -> String {
    if !x.is_finite() {
        return pyjson::float_repr(x);
    }
    let digits = format!("{:.0}", x.abs());
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if x.is_sign_negative() { format!("-{out}") } else { out }
}

/// The text of an HTML error page: tags dropped, whitespace collapsed, 300 characters.
fn page_text(raw: &[u8]) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new("<[^>]+>").unwrap()
    });
    let decoded = String::from_utf8_lossy(raw);
    let text = TAG.replace_all(&decoded, " ");
    let words: Vec<&str> = text.split(pystr::is_space).filter(|w| !w.is_empty()).collect();
    pystr::prefix(&words.join(" "), 300).to_owned()
}

/// `items[:n]` with Python's slice rules (a negative `n` counts from the end).
fn head<T>(items: &[T], n: i64) -> &[T] {
    let len = i64::try_from(items.len()).unwrap_or(i64::MAX);
    let end = if n < 0 { (len + n).max(0) } else { n.min(len) };
    &items[..usize::try_from(end).unwrap_or(0)]
}

// ---------- the adapter ----------

#[async_trait]
impl Adapter for GeoOverpass {
    type Input = OverpassInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, inp: OverpassInput) -> Result<RunSummary, AdapterError> {
        let feature = &inp.constraint;
        let ring = match (&inp.bbox, &inp.polygon) {
            (Some(bbox), _) => bbox_ring(*bbox),
            (None, Some(rings)) => rings.first().cloned().unwrap_or_default(),
            (None, None) => return Err(AdapterError::invalid_input("give either bbox or polygon")),
        };
        let area = ring_area_km2(&ring);
        let cap = config_float(ctx, "max_area_km2")?;
        if area > cap {
            return Err(AdapterError::invalid_input(format!(
                "search area is {} km², over the {} km² cap; narrow it first",
                thousands(area),
                thousands(cap)
            )));
        }
        let max_results = config_int(ctx, "max_results")?;
        let timeout_s = config_int(ctx, "query_timeout_s")?;
        let where_ = match inp.bbox {
            Some(bbox) => Area::Bbox(bbox),
            None => Area::Ring(&ring),
        };
        let ql = build_query(feature, where_, max_results, timeout_s, config_int(ctx, "maxsize_bytes")?)?;
        let endpoint = config_str(ctx, "endpoint")?;
        let query_ref = ctx
            .capture(
                ql.clone().into_bytes().into(),
                CaptureOptions {
                    mime: Some("text/plain".to_owned()),
                    original_name: Some("overpass_query.overpassql".to_owned()),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        ctx.progress(10.0, &format!("querying Overpass over {} km²", thousands(area))).await?;

        let mut req = OsmRequest::new(Method::POST, endpoint.clone(), "Overpass");
        req.headers = vec![("User-Agent".to_owned(), config_str(ctx, "client_name")?)];
        req.data = Some(vec![("data".to_owned(), ql)]);
        req.timeout = Duration::from_secs(u64::try_from(timeout_s.saturating_add(15)).unwrap_or(0));
        req.max_bytes = usize::try_from(config_int(ctx, "max_bytes")?).unwrap_or(0);
        let answer = request(ctx, &req).await?;
        if answer.status == 400 {
            // Overpass explains a refused query in an HTML body.
            return Err(AdapterError::parse_error(format!(
                "Overpass refused the query: {}",
                page_text(&answer.body)
            )));
        }
        if answer.status != 200 {
            return Err(AdapterError::parse_error(format!("Overpass: HTTP {}", answer.status)));
        }
        let mut transform = Map::new();
        transform.insert("op".to_owned(), json!("overpass_query"));
        transform.insert("query_sha256".to_owned(), json!(query_ref.sha256.to_string()));
        transform.insert("endpoint".to_owned(), json!(endpoint));
        ctx.capture(
            answer.body.clone().into(),
            CaptureOptions {
                mime: Some("application/json".to_owned()),
                source_url: Some(answer.url.clone()),
                original_name: Some("overpass_answer.json".to_owned()),
                transform: Some(transform),
                ..CaptureOptions::default()
            },
        )
        .await?;
        let data = match pyjson::loads(&answer.body) {
            Ok(data) => data,
            Err(e @ (pyjson::LoadError::Json(_) | pyjson::LoadError::Decode(_))) => {
                return Err(AdapterError::parse_error(format!("Overpass answer is not JSON: {e}")));
            }
            // `RecursionError` and the digit limit's `ValueError` escape the reference's `except`.
            Err(e) => return Err(AdapterError::parse_error(format!("{}: {e}", e.exception()))),
        };
        let answer = parse_answer(&data, feature.distance_m).map_err(|f| match f {
            ParseFail::NotAnAnswer(msg) | ParseFail::Uncaught(msg) => AdapterError::parse_error(msg),
        })?;
        if let Some(remark) = &answer.remark
            && remark.to_lowercase().contains("error")
        {
            return Err(AdapterError::invalid_input(format!(
                "Overpass gave up on the query ({}); narrow the area or the tags",
                pystr::prefix(remark, 200)
            )));
        }

        let hits = head(&answer.hits, max_results);
        for hit in hits {
            emit_result(ctx, hit).await?;
        }
        let cut = i64::try_from(answer.hits.len()).unwrap_or(i64::MAX) > max_results;
        ctx.progress(100.0, &format!("{} hits", hits.len())).await?;
        let mut message = format!(
            "{} {} over {} km²",
            hits.len(),
            if hits.len() == 1 { "hit" } else { "hits" },
            thousands(area)
        );
        if cut {
            message += &format!(" (cut at {max_results}; narrow the area or add tags)");
        }
        if let Some(stamp) = &answer.osm_timestamp {
            message += &format!(", OSM data of {stamp}");
        }
        Ok(RunSummary {
            message,
            results: i64::try_from(hits.len()).unwrap_or(i64::MAX),
            evidence: 2,
            tool_version: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_python_writes_them() {
        assert_eq!(thousands(405.2), "405");
        assert_eq!(thousands(2500.0), "2,500");
        assert_eq!(thousands(12_364.5), "12,364");
        assert_eq!(thousands(1_234_567.5), "1,234,568");
        assert_eq!(thousands(-1000.0), "-1,000");
        assert_eq!(thousands(f64::INFINITY), "inf");
        assert_eq!(head(&[1, 2, 3], -1), &[1, 2]);
        assert_eq!(head(&[1, 2, 3], -5), &[] as &[i32]);
        assert_eq!(head(&[1, 2, 3], 5), &[1, 2, 3]);
        assert_eq!(page_text(b"<p>Error:\n line 2</p>\x1c x"), "Error: line 2 x");
    }
}
