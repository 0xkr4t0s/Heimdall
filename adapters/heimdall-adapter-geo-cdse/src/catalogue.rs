//! The catalogue (STAC): the search request and what its answer says about each scene. Pure.

use heimdall_core::timeutil::py_isoformat;
use serde::Serialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::area::Area;
use crate::input::SearchInput;
use crate::scene::{Collection, Scene, zulu};

/// A scene that covers part of the area: one result of a search.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SentinelScene {
    /// The product's name, which a render takes as `scene_id`.
    pub id: String,
    pub collection: Collection,
    /// `sentinel-2b`.
    pub platform: Option<String>,
    /// When it was taken (Sentinel-2: when its strip was started, up to some minutes earlier).
    pub acquired_at: Option<String>,
    /// Percent of the whole scene; None for radar.
    pub cloud_cover: Option<f64>,
    /// The share of the search area the scene covers, 0 to 1.
    pub coverage: Option<f64>,
    /// West, south, east, north.
    pub bbox: Option<Vec<f64>>,
    pub geometry: Value,
    /// `ascending` or `descending`.
    pub orbit_state: Option<String>,
    pub relative_orbit: Option<i64>,
    /// The Sentinel-2 grid square (`33UUP`).
    pub grid: Option<String>,
    /// Radar: `IW`, `EW` or `SM`.
    pub instrument_mode: Option<String>,
    /// Radar: `["VV", "VH"]`.
    pub polarizations: Vec<String>,
    /// The scene in the catalogue.
    pub url: String,
    /// The scene as a map tile source, for an operator with a Sentinel Hub configuration (13 §6.5).
    pub tile_url: Option<String>,
}

/// The body of `POST /search`: newest first, one more than wanted to tell when there are more.
pub fn search_body(input: &SearchInput, collection: Collection) -> Value {
    let mut body = json!({
        "collections": [collection.id()],
        "datetime": format!("{}T00:00:00Z/{}T23:59:59.999999Z", input.date_from, input.date_to),
        "limit": input.max_results + 1,
        "sortby": [{"field": "properties.datetime", "direction": "desc"}],
        // The files of a scene are most of the answer, and nothing here reads them.
        "fields": {"exclude": ["assets", "links"]},
    });
    match &input.area {
        Area::Bbox(bbox) => body["bbox"] = json!(bbox),
        Area::Polygon(rings) => body["intersects"] = json!({"type": "Polygon", "coordinates": rings}),
    }
    if collection == Collection::Sentinel2 {
        body["filter-lang"] = json!("cql2-json");
        body["filter"] = json!({"op": "<=", "args": [{"property": "eo:cloud_cover"}, input.max_cloud]});
    }
    body
}

/// The page of a scene in the catalogue.
pub fn item_url(stac_url: &str, collection: Collection, id: &str) -> String {
    format!("{}/collections/{}/items/{id}", stac_url.trim_end_matches('/'), collection.id())
}

/// The scene as an XYZ tile address for `HEIMDALL_MAP__IMAGERY`. The operator puts in the instance id
/// and layer of their own Sentinel Hub configuration.
pub fn tile_url(scene: &Scene) -> String {
    let (from, to) = scene.window();
    format!(
        "https://sh.dataspace.copernicus.eu/ogc/wmts/<INSTANCE_ID>?SERVICE=WMTS&VERSION=1.0.0&REQUEST=GetTile\
         &LAYER=<LAYER>&TILEMATRIXSET=PopularWebMercator256&TILEMATRIX={{z}}&TILEROW={{y}}&TILECOL={{x}}\
         &FORMAT=image/png&TIME={}/{}",
        zulu(from),
        zulu(to)
    )
}

fn text(props: &Value, key: &str) -> Option<String> {
    props.get(key)?.as_str().map(str::to_owned)
}

/// `datetime`, or `start_datetime` where the catalogue leaves that null.
fn acquired(props: &Value) -> Option<String> {
    let raw = text(props, "datetime").or_else(|| text(props, "start_datetime"))?;
    OffsetDateTime::parse(&raw, &Rfc3339).ok().map(py_isoformat)
}

/// One scene of the answer; None when it has no id or is of another collection.
pub fn parse_scene(
    item: &Value,
    collection: Collection,
    area: &Area,
    stac_url: &str,
) -> Option<SentinelScene> {
    let id = item.get("id")?.as_str()?.to_owned();
    if item.get("collection").and_then(Value::as_str).is_some_and(|c| c != collection.id()) {
        return None;
    }
    let none = Value::Null;
    let props = item.get("properties").unwrap_or(&none);
    let geometry = item.get("geometry").cloned().unwrap_or(Value::Null);
    let bbox = item
        .get("bbox")
        .and_then(Value::as_array)
        .and_then(|b| b.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>())
        .filter(|b| b.len() == 4);
    let polarizations = props
        .get("sar:polarizations")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    Some(SentinelScene {
        collection,
        platform: text(props, "platform"),
        acquired_at: acquired(props),
        cloud_cover: props.get("eo:cloud_cover").and_then(Value::as_f64),
        coverage: area.covered_by(&geometry),
        bbox,
        geometry,
        orbit_state: text(props, "sat:orbit_state"),
        relative_orbit: props.get("sat:relative_orbit").and_then(Value::as_i64),
        grid: text(props, "grid:code").map(|g| g.trim_start_matches("MGRS-").to_owned()),
        instrument_mode: text(props, "sar:instrument_mode"),
        polarizations,
        url: item_url(stac_url, collection, &id),
        tile_url: Scene::parse(&id).as_ref().map(tile_url),
        id,
    })
}

/// The scenes of a search answer in its order, and how many entries couldn't be read; None when it
/// isn't a search answer.
pub fn parse_search(
    answer: &Value,
    collection: Collection,
    area: &Area,
    stac_url: &str,
) -> Option<(Vec<SentinelScene>, usize)> {
    let features = answer.get("features")?.as_array()?;
    let scenes: Vec<SentinelScene> =
        features.iter().filter_map(|item| parse_scene(item, collection, area, stac_url)).collect();
    let unread = features.len() - scenes.len();
    Some((scenes, unread))
}
