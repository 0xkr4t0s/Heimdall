//! `geo_nominatim` (GEO-015, card A14): geocode a place name, or name the place at a point, with
//! Nominatim. Port of `backend/heimdall/adapters/geo_nominatim/`.
//!
//! Forward (`query`): text read in the picture or said in a video ("Dworzec Centralny", a shop sign
//! with a town name) becomes candidate locations, optionally limited to countries or a box. Reverse
//! (`latitude` and `longitude`): a candidate point gets its address, so the agent and the operator
//! can check it against the text in the picture (13 §6).
//!
//! Each answer is captured as evidence, each place is a run result, and nothing is written to the
//! graph. The public instance's policy (11-data-sources) allows one request a second from one
//! thread, asks for a User-Agent that names the application, and blocks clients that repeat the
//! same query: the rate limit and `client_name` in adapter.toml cover the first two, and identical
//! requests are answered from memory for `cache_ttl_s` (the answer is still captured, so the run has
//! its evidence; identical bytes are one blob).
//!
//! The reference keeps that cache in a module global, one per worker process. Here it lives in the
//! adapter value, which the catalogue builds once per process; the effect is the same, and two
//! values (two tests) don't share answers.

pub mod input;
pub mod parse;

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result, pyfloat, pystr,
};
use serde_json::Value;

pub use input::NominatimInput;
pub use parse::{NominatimPlace, ParseFail, parse_place, parse_reverse, parse_search};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// The most answers the cache keeps; the oldest goes first.
pub const CACHE_MAX: usize = 512;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_nominatim's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoNominatim {
    GeoNominatim::default()
}

/// Request URL → (fetched at, body), in insertion order (a refreshed entry keeps its place, as a
/// Python dict does).
type Cache = Vec<(String, Instant, Arc<Vec<u8>>)>;

/// The adapter, with its answer cache.
#[derive(Debug, Clone, Default)]
pub struct GeoNominatim {
    cache: Arc<Mutex<Cache>>,
}

impl GeoNominatim {
    /// How many answers the cache holds.
    pub fn cached(&self) -> usize {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    fn lookup(&self, url: &str, ttl: f64) -> Option<Arc<Vec<u8>>> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, at, body) = cache.iter().find(|(u, _, _)| u == url)?;
        (at.elapsed().as_secs_f64() < ttl).then(|| body.clone())
    }

    fn store(&self, url: &str, body: Arc<Vec<u8>>) {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= CACHE_MAX {
            cache.remove(0);
        }
        let now = Instant::now();
        match cache.iter_mut().find(|(u, _, _)| u == url) {
            Some(entry) => {
                entry.1 = now;
                entry.2 = body;
            }
            None => cache.push((url.to_owned(), now, body)),
        }
    }
}

// ---------- config ----------

fn config<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a Value, AdapterError> {
    ctx.config().get(key).ok_or_else(|| AdapterError::parse_error(format!("KeyError: {}", pystr::repr(key))))
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `float(ctx.config[key])`; what Python raises otherwise fails the run.
fn config_float(ctx: &dyn RunContext, key: &str) -> Result<f64, AdapterError> {
    let value = config(ctx, key)?;
    match value {
        Value::Number(n) => n.as_f64().ok_or_else(|| AdapterError::parse_error("bad number")),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => pyfloat::parse(s).ok_or_else(|| {
            AdapterError::parse_error(format!(
                "ValueError: could not convert string to float: {}",
                pystr::repr(s)
            ))
        }),
        other => Err(AdapterError::parse_error(format!(
            "TypeError: float() argument must be a string or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// `int(ctx.config[key])`; what Python raises otherwise fails the run.
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<i64, AdapterError> {
    let value = config(ctx, key)?;
    #[allow(clippy::cast_possible_truncation)] // `int(float)` truncates
    let parsed = match value {
        Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64))
        }
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => {
            let text = pystr::strip(s);
            let ok = !text.starts_with('_') && !text.ends_with('_') && !text.contains("__");
            if ok { text.replace('_', "").parse::<i64>().ok() } else { None }
        }
        _ => None,
    };
    parsed.ok_or_else(|| match value {
        Value::String(s) => AdapterError::parse_error(format!(
            "ValueError: invalid literal for int() with base 10: {}",
            pystr::repr(s)
        )),
        other => AdapterError::parse_error(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        )),
    })
}

/// `str(ctx.config[key])`.
fn config_str(ctx: &dyn RunContext, key: &str) -> Result<String, AdapterError> {
    Ok(match config(ctx, key)? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

// ---------- the request ----------

/// `urllib.parse.quote_plus`: letters, digits and `_.-~` kept, a space as `+`, every other UTF-8
/// byte as `%XX`.
pub fn quote_plus(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `request_url(endpoint, inp)`: the full request URL; parameters in a fixed order, so it doubles as
/// the cache key.
pub fn request_url(endpoint: &str, inp: &NominatimInput) -> String {
    let mut params: Vec<(&str, String)> =
        vec![("format", "jsonv2".to_owned()), ("addressdetails", "1".to_owned())];
    let path = match (&inp.query, inp.latitude, inp.longitude) {
        (Some(query), _, _) => {
            params.push(("q", query.clone()));
            params.push(("limit", inp.limit.to_string()));
            if !inp.country_codes.is_empty() {
                params.push(("countrycodes", inp.country_codes.join(",")));
            }
            if let Some(viewbox) = inp.viewbox {
                let box_: Vec<String> = viewbox.iter().map(|x| format!("{x:.6}")).collect();
                params.push(("viewbox", box_.join(",")));
                params.push(("bounded", "1".to_owned()));
            }
            "/search"
        }
        (None, lat, lon) => {
            params.push(("lat", format!("{:.7}", lat.unwrap_or_default())));
            params.push(("lon", format!("{:.7}", lon.unwrap_or_default())));
            params.push(("zoom", inp.zoom.to_string()));
            "/reverse"
        }
    };
    if let Some(language) = &inp.language {
        params.push(("accept-language", language.clone()));
    }
    let query: Vec<String> =
        params.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect();
    format!("{}{path}?{}", endpoint.trim_end_matches('/'), query.join("&"))
}

/// `_error(raw)`: what a refused request's body says, at most 200 characters.
pub fn error_text(raw: &[u8]) -> Result<String, AdapterError> {
    match pyjson::loads(raw) {
        Ok(data) => {
            let err = match &data {
                PyJson::Dict(_) => data.get("error"),
                _ => None,
            };
            if let Some(err @ PyJson::Dict(_)) = err {
                let text = err.get("message").unwrap_or(err).py_str();
                return Ok(pystr::prefix(&text, 200).to_owned());
            }
            if let Some(err) = err.filter(|e| e.truthy()) {
                return Ok(pystr::prefix(&err.py_str(), 200).to_owned());
            }
        }
        Err(pyjson::LoadError::Json(_) | pyjson::LoadError::Decode(_)) => {}
        // `RecursionError` and the digit limit's `ValueError` escape the reference's `except`.
        Err(e) => return Err(AdapterError::parse_error(format!("{}: {e}", e.exception()))),
    }
    Ok(pystr::prefix(&String::from_utf8_lossy(raw), 200).to_owned())
}

fn parse_fail(f: ParseFail) -> AdapterError {
    match f {
        ParseFail::NotAnAnswer(msg) | ParseFail::Uncaught(msg) => AdapterError::parse_error(msg),
    }
}

// ---------- the adapter ----------

impl GeoNominatim {
    async fn get(&self, ctx: &dyn RunContext, url: &str) -> Result<Arc<Vec<u8>>, AdapterError> {
        let ttl = config_float(ctx, "cache_ttl_s")?;
        if let Some(body) = self.lookup(url, ttl) {
            ctx.log().info("nominatim.cached", &[]);
            return Ok(body);
        }
        let mut req = OsmRequest::new(Method::GET, url, "Nominatim");
        req.headers = vec![
            ("User-Agent".to_owned(), config_str(ctx, "client_name")?),
            ("Accept".to_owned(), "application/json".to_owned()),
        ];
        req.timeout = Duration::from_secs(20);
        req.max_bytes = usize::try_from(config_int(ctx, "max_bytes")?).unwrap_or(0);
        let answer = request(ctx, &req).await?;
        if answer.status == 400 {
            return Err(AdapterError::invalid_input(format!(
                "Nominatim refused the request: {}",
                error_text(&answer.body)?
            )));
        }
        if answer.status != 200 {
            return Err(AdapterError::parse_error(format!("Nominatim: HTTP {}", answer.status)));
        }
        let body = Arc::new(answer.body);
        self.store(url, body.clone());
        Ok(body)
    }
}

#[async_trait]
impl Adapter for GeoNominatim {
    type Input = NominatimInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, inp: NominatimInput) -> Result<RunSummary, AdapterError> {
        let url = request_url(&config_str(ctx, "endpoint")?, &inp);
        let raw = self.get(ctx, &url).await?;
        ctx.capture(
            raw.as_ref().clone().into(),
            CaptureOptions {
                mime: Some("application/json".to_owned()),
                source_url: Some(url.clone()),
                original_name: Some(format!(
                    "nominatim_{}.json",
                    if inp.reverse() { "reverse" } else { "search" }
                )),
                ..CaptureOptions::default()
            },
        )
        .await?;
        let data = match pyjson::loads(&raw) {
            Ok(data) => data,
            Err(e @ (pyjson::LoadError::Json(_) | pyjson::LoadError::Decode(_))) => {
                return Err(AdapterError::parse_error(format!("Nominatim answer is not JSON: {e}")));
            }
            Err(e) => return Err(AdapterError::parse_error(format!("{}: {e}", e.exception()))),
        };

        let summary = |message: String, results: usize| RunSummary {
            message,
            results: i64::try_from(results).unwrap_or(i64::MAX),
            evidence: 1,
            tool_version: None,
        };
        if inp.reverse() {
            return Ok(match parse_reverse(&data).map_err(parse_fail)? {
                None => summary("no address at this point".to_owned(), 0),
                Some(place) => {
                    emit_result(ctx, &place).await?;
                    summary(pystr::prefix(&place.display_name, 200).to_owned(), 1)
                }
            });
        }
        let places = parse_search(&data).map_err(parse_fail)?;
        for place in &places {
            emit_result(ctx, place).await?;
        }
        let Some(first) = places.first() else {
            return Ok(summary(
                format!("no place matches {}", pystr::repr(inp.query.as_deref().unwrap_or_default())),
                0,
            ));
        };
        Ok(summary(
            format!(
                "{} {}; first: {}",
                places.len(),
                if places.len() == 1 { "place" } else { "places" },
                pystr::prefix(&first.display_name, 120)
            ),
            places.len(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_plus_is_pythons() {
        assert_eq!(quote_plus("a b&c=d/é~_.-*"), "a+b%26c%3Dd%2F%C3%A9~_.-%2A");
    }
}
