//! Hands what `geo_overpass` and `geo_overture` found to the solver (13 §4.1, "Input from tools").
//!
//! The runtime's `tool_result` step holds at most 20 hits and no solver input. The whole answer is
//! evidence, so a round reads it from there and writes a second `tool_result` step for the same call
//! with a `solver` object, before it asks the model anything: the model then sees the candidates as
//! the search left them.

use heimdall_adapter_sdk::{AdapterError, RunContext};
use heimdall_geoint_types::{
    Area, FeatureHits, NearFeatureValue, Position, Ring, SolverFacts, ToolResult, ToolStatus,
};
use serde_json::{Map, Value, json};

/// The most points one search may hand over (`FeatureHits::points`).
const MAX_POINTS: usize = 10_000;

/// The area a search covered: its polygon, or its box `[west, south, east, north]`.
fn searched(input: &Map<String, Value>) -> Option<Area> {
    if let Some(polygon) = input.get("polygon").filter(|p| !p.is_null()) {
        return serde_json::from_value(polygon.clone()).ok();
    }
    let b: Vec<f64> = input.get("bbox")?.as_array()?.iter().filter_map(Value::as_f64).collect();
    let [w, s, e, n] = b[..] else { return None };
    let corner = |lon, lat| Position::new(lon, lat).ok();
    let ring = vec![corner(w, s)?, corner(e, s)?, corner(e, n)?, corner(w, n)?, corner(w, s)?];
    (w < e && s < n).then_some(Area::Polygon { coordinates: vec![Ring(ring)] })
}

/// The points of an Overpass JSON answer: nodes, and the centres of ways and relations.
fn points(answer: &Value) -> Option<Vec<Position>> {
    let elements = answer.get("elements")?.as_array()?;
    let point = |el: &Value| {
        let at = if el.get("type")? == "node" { el } else { el.get("center")? };
        Position::new(at.get("lon")?.as_f64()?, at.get("lat")?.as_f64()?).ok()
    };
    Some(elements.iter().filter_map(point).collect())
}

/// The answer a search captured.
async fn answer(ctx: &dyn RunContext, result: &ToolResult) -> Result<Option<Vec<Position>>, AdapterError> {
    for e in result.evidence.iter().rev().filter(|e| e.mime.contains("json")) {
        let Some(file) = ctx.read_evidence(&e.sha256).await? else { continue };
        let Ok(raw) = tokio::fs::read(&file.path).await else { continue };
        if let Some(points) = serde_json::from_slice(&raw).ok().as_ref().and_then(points) {
            return Ok(Some(points));
        }
    }
    Ok(None)
}

/// The hits as the step itself holds them.
fn kept(result: &ToolResult) -> Vec<Position> {
    let point = |r: &Map<String, Value>| {
        let p = r.get("payload")?;
        Position::new(p.get("lon")?.as_f64()?, p.get("lat")?.as_f64()?).ok()
    };
    result.results.iter().filter_map(point).collect()
}

/// The country-wide search writes what it searched and found into its evidence, a GeoJSON file, along
/// with whether the hits are all there are.
async fn overture(ctx: &dyn RunContext, result: &ToolResult) -> Result<Option<SolverFacts>, AdapterError> {
    let read = |raw: &[u8]| {
        let file: Value = serde_json::from_slice(raw).ok()?;
        let search = file.get("search")?;
        let value: NearFeatureValue =
            serde_json::from_value(search.get("constraint")?.get("value")?.clone()).ok()?;
        let searched: Area = serde_json::from_value(search.get("searched")?.clone()).ok()?;
        let place = |f: &Value| {
            let at = f.get("geometry")?.get("coordinates")?;
            Position::new(at.get(0)?.as_f64()?, at.get(1)?.as_f64()?).ok()
        };
        let mut points: Vec<Position> = file.get("features")?.as_array()?.iter().filter_map(place).collect();
        let truncated = search.get("complete") != Some(&Value::Bool(true)) || points.len() > MAX_POINTS;
        points.truncate(MAX_POINTS);
        Some(FeatureHits { value, searched, points, truncated })
    };
    for e in result.evidence.iter().rev().filter(|e| e.mime.contains("json")) {
        let Some(file) = ctx.read_evidence(&e.sha256).await? else { continue };
        let Ok(raw) = tokio::fs::read(&file.path).await else { continue };
        if let Some(hits) = read(&raw) {
            return Ok(Some(SolverFacts { near_feature: vec![hits], ..SolverFacts::default() }));
        }
    }
    Ok(None)
}

/// What a finished feature search tells the solver; `None` for any other call.
pub async fn of(ctx: &dyn RunContext, result: &ToolResult) -> Result<Option<SolverFacts>, AdapterError> {
    if result.status != ToolStatus::Succeeded {
        return Ok(None);
    }
    match result.tool.as_str() {
        "geo_overpass" => {}
        "geo_overture" => return overture(ctx, result).await,
        _ => return Ok(None),
    }
    let value = result.input.get("constraint").and_then(|c| c.get("value"));
    let value = value.and_then(|v| serde_json::from_value::<NearFeatureValue>(v.clone()).ok());
    let (Some(value), Some(searched)) = (value, searched(&result.input)) else { return Ok(None) };
    let mut points = answer(ctx, result).await?.unwrap_or_else(|| kept(result));
    // The query asks for one hit more than the tool returns, so a cut answer holds more points than
    // hits; and a step that lost its evidence holds fewer. Neither may rule a candidate out.
    let found = i64::try_from(points.len()).unwrap_or(i64::MAX);
    let truncated = found != result.results_total || points.len() > MAX_POINTS;
    points.truncate(MAX_POINTS);
    let near_feature = vec![FeatureHits { value, searched, points, truncated }];
    Ok(Some(SolverFacts { near_feature, ..SolverFacts::default() }))
}

/// The payload of the step that carries `facts`: still a `ToolResult` of the same call, without the
/// results and evidence the runtime's own step has.
pub fn step(result: &ToolResult, facts: &SolverFacts) -> Map<String, Value> {
    let points: usize = facts.near_feature.iter().map(|f| f.points.len()).sum();
    let slim = ToolResult {
        summary: format!("{points} places given to the constraint solver"),
        results: Vec::new(),
        evidence: Vec::new(),
        ..result.clone()
    };
    let mut payload = match serde_json::to_value(slim) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    payload.insert("solver".to_owned(), json!(facts));
    payload
}
