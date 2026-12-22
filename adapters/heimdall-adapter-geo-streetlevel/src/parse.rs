//! Pure functions: the search boxes, Mapillary's answers to photos, its refusals to typed errors.

use std::time::Duration;

use heimdall_core::AdapterError;
use heimdall_core::timeutil::py_isoformat;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

/// What a search asks for about each photo.
pub const SEARCH_FIELDS: &str = "id,geometry,computed_geometry,compass_angle,computed_compass_angle,\
captured_at,camera_type,is_pano,width,height,sequence,creator";

/// Metres per degree of latitude on the sphere [`distance_m`] uses.
const METRES_PER_DEGREE: f64 = EARTH_RADIUS_M * std::f64::consts::PI / 180.0;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Where a photo's position or direction comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Corrected by Mapillary, by matching the photo with its neighbours.
    Computed,
    /// As the camera recorded it.
    Original,
}

/// A photo a search answered with.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    pub position_from: Origin,
    /// Degrees clockwise from north, 0 up to 360.
    pub compass_angle: Option<f64>,
    pub compass_from: Option<Origin>,
    /// When it was taken: UTC, ISO 8601.
    pub captured_at: Option<String>,
    pub camera_type: Option<String>,
    pub is_pano: bool,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub sequence: Option<String>,
    pub creator: Option<String>,
}

/// A search's answer, read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Found {
    pub photos: Vec<Photo>,
    /// Rows in the answer, readable or not.
    pub rows: usize,
}

/// Great-circle distance in metres.
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * a.sqrt().min(1.0).asin()
}

/// The smallest angle between two directions, 0 to 180.
pub fn angle_between(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// The `bbox` values (west,south,east,north) covering the circle: one, or two where it crosses the
/// antimeridian, since a box there would have its west edge east of its east edge.
pub fn search_boxes(lat: f64, lon: f64, radius_m: f64) -> Vec<String> {
    // A hair wider than the circle, so rounding to 7 decimals (1 cm) never cuts it.
    let half_lat = radius_m / METRES_PER_DEGREE + 1e-6;
    let half_lon = half_lat / (lat.abs() + half_lat).to_radians().cos();
    let (south, north) = (lat - half_lat, lat + half_lat);
    let (west, east) = (lon - half_lon, lon + half_lon);
    let text = |w: f64, e: f64| format!("{w:.7},{south:.7},{e:.7},{north:.7}");
    if west < -180.0 {
        vec![text(-180.0, east), text(west + 360.0, 180.0)]
    } else if east > 180.0 {
        vec![text(west, 180.0), text(-180.0, east - 360.0)]
    } else {
        vec![text(west, east)]
    }
}

/// An id is put into a URL path and a file name, so only a plain token counts as one.
fn token(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_u64() => n.to_string(),
        _ => return None,
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    (!text.is_empty() && text.len() <= 64 && text.chars().all(plain)).then_some(text)
}

/// A GeoJSON point's latitude and longitude, if it is one on the globe.
fn point(value: Option<&Value>) -> Option<(f64, f64)> {
    let coordinates = value?.get("coordinates")?.as_array()?;
    let (lon, lat) = (coordinates.first()?.as_f64()?, coordinates.get(1)?.as_f64()?);
    ((-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat)).then_some((lat, lon))
}

/// An angle from Mapillary as 0 up to 360. The camera's own value may be negative when unknown.
fn compass(value: Option<&Value>) -> Option<f64> {
    let angle = value?.as_f64()?;
    (0.0..=360.0).contains(&angle).then(|| angle % 360.0)
}

/// `captured_at`, in milliseconds since 1970. Zero is a camera without a clock.
fn captured_at(value: Option<&Value>) -> Option<String> {
    let ms = value?.as_i64().filter(|ms| *ms > 0)?;
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok().map(py_isoformat)
}

fn text(value: Option<&Value>) -> Option<String> {
    value?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn photo(row: &Value) -> Option<Photo> {
    let id = token(row.get("id")?)?;
    let ((lat, lon), position_from) = point(row.get("computed_geometry"))
        .map(|p| (p, Origin::Computed))
        .or_else(|| point(row.get("geometry")).map(|p| (p, Origin::Original)))?;
    let direction = compass(row.get("computed_compass_angle"))
        .map(|a| (a, Origin::Computed))
        .or_else(|| compass(row.get("compass_angle")).map(|a| (a, Origin::Original)));
    let camera_type = text(row.get("camera_type"));
    let is_pano = row
        .get("is_pano")
        .and_then(Value::as_bool)
        .unwrap_or(matches!(camera_type.as_deref(), Some("spherical" | "equirectangular")));
    Some(Photo {
        id,
        lat,
        lon,
        position_from,
        compass_angle: direction.map(|(a, _)| a),
        compass_from: direction.map(|(_, from)| from),
        captured_at: captured_at(row.get("captured_at")),
        camera_type,
        is_pano,
        width: row.get("width").and_then(Value::as_i64),
        height: row.get("height").and_then(Value::as_i64),
        sequence: text(row.get("sequence")),
        creator: row.get("creator").and_then(|c| text(c.get("username"))),
    })
}

/// A search's answer. A row without a usable id or position is left out of `photos`.
pub fn parse_search(body: &[u8]) -> Result<Found, AdapterError> {
    let answer: Value = serde_json::from_slice(body)
        .map_err(|_| AdapterError::parse_error("Mapillary: the search answer is not JSON"))?;
    let rows = answer
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| AdapterError::parse_error("Mapillary: the search answer has no photo list"))?;
    Ok(Found { photos: rows.iter().filter_map(photo).collect(), rows: rows.len() })
}

/// The address of a photo's picture, from its lookup answer.
pub fn picture_url(body: &[u8], field: &str) -> Option<String> {
    let answer: Value = serde_json::from_slice(body).ok()?;
    text(answer.get(field))
}

/// The field that holds the picture. 2048 pixels is plenty for an ordinary photo, but spread over a
/// full circle it leaves a 90° view 512 pixels wide, so a 360° photo is taken at its original size.
pub fn picture_field(is_pano: bool) -> &'static str {
    if is_pano { "thumb_original_url" } else { "thumb_2048_url" }
}

/// Why the API didn't answer a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// The box holds more photos than one search may touch: a smaller one can work.
    TooMany(String),
    Error(AdapterError),
}

/// What an answer other than 200 means. The API is a Facebook Graph API: the reason is in the body's
/// `error` (`code`, `message`), and the HTTP status alone doesn't tell a bad token (190) from a used
/// up quota (4) or a search over too many photos (1 or 100).
pub fn refusal(status: u16, retry_after: Option<Duration>, body: &[u8]) -> Refusal {
    let answer: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error = answer.get("error");
    let code = error.and_then(|e| e.get("code")).and_then(Value::as_i64);
    let message: String = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect();
    let said =
        if message.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {message}") };
    let lower = message.to_lowercase();
    if lower.contains("reduce the amount of data") || lower.contains("smaller bbox") {
        return Refusal::TooMany(format!("Mapillary: {said}"));
    }
    Refusal::Error(match (status, code) {
        (429, _) | (_, Some(4 | 17 | 32 | 613)) => {
            AdapterError::rate_limited(format!("Mapillary: {said}"), retry_after)
        }
        (401, _) | (_, Some(102 | 190)) => {
            AdapterError::not_configured(format!("Mapillary refused the access token ({said})"))
        }
        (403, _) => AdapterError::blocked(format!("Mapillary: {said}")),
        (500.., _) => AdapterError::source_unavailable(format!("Mapillary: {said}")),
        _ => AdapterError::parse_error(format!("Mapillary: {said}")),
    })
}
