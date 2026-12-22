//! `geo_streetlevel` (MG.5c, GEO-017): street-level photos near a point, from Mapillary's API v4.
//!
//! The geolocation agent and the operator use it to compare a candidate place with the picture. A
//! run searches the box around the point, keeps the photos within the radius, lists the nearest with
//! their position, compass angle and date, and captures the first few as evidence, with the search
//! answer they came from. Only a position leaves the platform. Nothing is written to the graph.
//!
//! The API returns photos in no useful order and cuts a full answer short, so a search that comes
//! back full is repeated over a smaller circle until one is complete: the nearest photos are then
//! known to be the nearest.

pub mod input;
pub mod parse;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, ErrorClass, HttpError, RunContext, RunSummary,
    cancelled, check_public_url, emit_result, is_cancelled,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use input::StreetLevelInput;
use parse::{Origin, Photo, Refusal};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_streetlevel's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoStreetLevel {
    GeoStreetLevel
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How many circles a run tries, each half as wide as the last.
const MAX_CIRCLES: usize = 6;

/// One photo near the point: the adapter's result type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreetLevelImage {
    /// `mapillary`; other sources of street-level photos may follow.
    pub source: String,
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    pub position_from: Origin,
    /// Metres from the point asked for.
    pub distance_m: f64,
    /// The way the camera looks, in degrees clockwise from north.
    pub compass_angle: Option<f64>,
    pub compass_from: Option<Origin>,
    /// UTC, ISO 8601.
    pub captured_at: Option<String>,
    pub is_pano: bool,
    pub camera_type: Option<String>,
    /// The original photo's size.
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// The drive or walk the photo belongs to.
    pub sequence: Option<String>,
    pub creator: Option<String>,
    /// The photo on mapillary.com.
    pub url: String,
    pub evidence_sha256: Option<String>,
    /// Why a photo that was to be captured wasn't.
    pub capture_error: Option<String>,
}

/// A config value as a whole number (an environment override arrives as text).
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<usize, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| AdapterError::not_configured(format!("geo_streetlevel: {key} is not a whole number")))
}

fn config_text<'a>(ctx: &'a dyn RunContext, key: &str) -> &'a str {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

/// Replaces the token wherever it stands in `body`, so it can't reach evidence or an error text (a
/// Graph API can repeat it in the address of a next page, where its `|` is percent-encoded).
fn without_token(body: Vec<u8>, token: &str) -> Vec<u8> {
    let encoded = token.replace('|', "%7C");
    match std::str::from_utf8(&body) {
        Ok(text) if text.contains(token) || text.contains(&encoded) => {
            text.replace(token, "[token]").replace(&encoded, "[token]").into_bytes()
        }
        _ => body,
    }
}

struct Answer {
    status: u16,
    retry_after: Option<Duration>,
    body: Vec<u8>,
}

/// One GET, given up as soon as the run is cancelled. Redirects are not followed: neither the API nor
/// its picture store needs one, and one could point anywhere.
async fn get(
    ctx: &dyn RunContext,
    label: &str,
    url: &str,
    query: Vec<(String, String)>,
    headers: HeaderMap,
    max_bytes: usize,
) -> Result<Answer, AdapterError> {
    check_public_url(url)?;
    if ctx.cancelled().is_set() {
        return Err(cancelled());
    }
    let fetch = async {
        let failed = |e| HttpError::Request(e).into_adapter_error(label);
        let mut resp = ctx
            .http()?
            .get(url)
            .query(query)
            .headers(headers)
            .follow_redirects(false)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.into_adapter_error(label))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.trim().parse().ok())
            .map(Duration::from_secs);
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(failed)? {
            body.extend_from_slice(&chunk);
            if body.len() > max_bytes {
                return Err(AdapterError::parse_error(format!(
                    "{label}: answer bigger than {max_bytes} bytes"
                )));
            }
        }
        Ok(Answer { status, retry_after, body })
    };
    tokio::select! {
        answer = fetch => answer,
        () = ctx.cancelled().wait() => Err(cancelled()),
    }
}

/// The API of one run: its address and token.
struct Api<'a> {
    ctx: &'a dyn RunContext,
    endpoint: &'a str,
    token: &'a str,
    max_bytes: usize,
}

impl Api<'_> {
    /// The body of a 200 answer. The token goes in the `Authorization` header, never in the URL, which
    /// is recorded with the evidence.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, Refusal> {
        let mut auth = HeaderValue::from_str(&format!("OAuth {}", self.token)).map_err(|_| {
            Refusal::Error(AdapterError::not_configured(
                "geo_streetlevel: the access token has unusable characters",
            ))
        })?;
        auth.set_sensitive(true);
        let query = query.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let headers = HeaderMap::from_iter([(AUTHORIZATION, auth)]);
        let url = format!("{}/{path}", self.endpoint);
        let answer =
            get(self.ctx, "Mapillary", &url, query, headers, self.max_bytes).await.map_err(Refusal::Error)?;
        let body = without_token(answer.body, self.token);
        if answer.status == 200 {
            Ok(body)
        } else {
            Err(parse::refusal(answer.status, answer.retry_after, &body))
        }
    }
}

/// What the searches of a run found.
#[derive(Default)]
struct Nearby {
    /// Photos within the radius asked for, with their distance and the search answer that listed them.
    photos: BTreeMap<String, (Photo, f64, String)>,
    /// The radius within which every photo is known.
    complete_m: Option<f64>,
    /// Search answers captured.
    answers: i64,
}

async fn search(api: &Api<'_>, input: &StreetLevelInput) -> Result<Nearby, AdapterError> {
    let ctx = api.ctx;
    let limit = config_int(ctx, "search_limit")?;
    let limit_text = limit.to_string();
    let mut nearby = Nearby::default();
    let mut radius = input.radius_m;
    let mut refused = None;
    for _ in 0..MAX_CIRCLES {
        let mut complete = true;
        for bbox in parse::search_boxes(input.latitude, input.longitude, radius) {
            let query = [("fields", parse::SEARCH_FIELDS), ("bbox", &bbox), ("limit", &limit_text)];
            let body = match api.get("images", &query).await {
                Ok(body) => body,
                Err(Refusal::TooMany(message)) => {
                    refused = Some(message);
                    complete = false;
                    continue;
                }
                Err(Refusal::Error(e)) => return Err(e),
            };
            let found = parse::parse_search(&body)?;
            let request = json!({
                "op": "mapillary_search",
                "endpoint": api.endpoint,
                "bbox": bbox,
                "limit": limit,
                "fields": parse::SEARCH_FIELDS,
                "center": [input.longitude, input.latitude],
                "radius_m": radius,
            });
            let options = CaptureOptions {
                mime: Some("application/json".to_owned()),
                origin: Some("api".to_owned()),
                source_url: Some(format!(
                    "{}/images?fields={}&bbox={bbox}&limit={limit}",
                    api.endpoint,
                    parse::SEARCH_FIELDS
                )),
                original_name: Some(format!("mapillary_{:.5}_{:.5}.json", input.latitude, input.longitude)),
                transform: request.as_object().cloned(),
                ..CaptureOptions::default()
            };
            let answer = ctx.capture(body.into(), options).await?.sha256.to_string();
            nearby.answers += 1;
            complete &= found.rows < limit;
            if found.photos.len() < found.rows {
                let unreadable = found.rows - found.photos.len();
                ctx.log().info("streetlevel.rows_skipped", &[("rows", json!(unreadable))]);
            }
            for photo in found.photos {
                let distance = parse::distance_m(input.latitude, input.longitude, photo.lat, photo.lon);
                if distance <= input.radius_m {
                    nearby.photos.entry(photo.id.clone()).or_insert((photo, distance, answer.clone()));
                }
            }
        }
        if complete {
            nearby.complete_m = Some(radius);
            break;
        }
        radius /= 2.0;
    }
    match refused {
        // Not one search was answered: there is nothing to show.
        Some(message) if nearby.answers == 0 => Err(AdapterError::source_unavailable(message)),
        _ => Ok(nearby),
    }
}

/// The picture's type and size, read from its first bytes; None when it isn't a picture.
fn picture_kind(raw: &[u8]) -> Option<(&'static str, &'static str, u32, u32)> {
    let reader = image::ImageReader::new(Cursor::new(raw)).with_guessed_format().ok()?;
    let (mime, extension) = match reader.format()? {
        image::ImageFormat::Jpeg => ("image/jpeg", "jpg"),
        image::ImageFormat::Png => ("image/png", "png"),
        image::ImageFormat::WebP => ("image/webp", "webp"),
        _ => return None,
    };
    let (width, height) = reader.into_dimensions().ok()?;
    Some((mime, extension, width, height))
}

/// Fetches a photo and captures it; returns the evidence's hash.
async fn capture_photo(
    api: &Api<'_>,
    input: &StreetLevelInput,
    image: &StreetLevelImage,
    search_sha256: &str,
) -> Result<String, AdapterError> {
    let field = parse::picture_field(image.is_pano);
    // Asked for one photo at a time: the addresses are signed and expire, and a search answer with
    // them would be several times bigger.
    let body = match api.get(&image.id, &[("fields", field)]).await {
        Ok(body) => body,
        Err(Refusal::Error(e)) => return Err(e),
        Err(Refusal::TooMany(message)) => return Err(AdapterError::source_unavailable(message)),
    };
    let from = parse::picture_url(&body, field)
        .ok_or_else(|| AdapterError::parse_error("Mapillary gave no address for the picture"))?;
    let max_bytes = config_int(api.ctx, "max_image_bytes")?;
    let answer = get(api.ctx, "Mapillary picture", &from, Vec::new(), HeaderMap::new(), max_bytes).await?;
    if answer.status != 200 {
        let message = format!("Mapillary picture: HTTP {}", answer.status);
        return Err(match answer.status {
            429 => AdapterError::rate_limited(message, answer.retry_after),
            _ => AdapterError::source_unavailable(message),
        });
    }
    let (mime, extension, width, height) = picture_kind(&answer.body)
        .ok_or_else(|| AdapterError::parse_error("Mapillary picture: not a picture"))?;
    let mut transform = Map::new();
    if let Ok(Value::Object(record)) = serde_json::to_value(image) {
        transform.extend(record);
    }
    // The evidence item is this photo; what the result says about its capture is not known yet.
    transform.remove("evidence_sha256");
    transform.remove("capture_error");
    transform.remove("url");
    transform.insert("op".to_owned(), json!("street_level_image"));
    transform.insert("requested".to_owned(), json!({"lat": input.latitude, "lon": input.longitude}));
    transform.insert("search_sha256".to_owned(), json!(search_sha256));
    transform
        .insert("picture".to_owned(), json!({"field": field, "url": from, "width": width, "height": height}));
    let options = CaptureOptions {
        mime: Some(mime.to_owned()),
        origin: Some("download".to_owned()),
        source_url: Some(image.url.clone()),
        original_name: Some(format!("mapillary_{}.{extension}", image.id)),
        transform: Some(transform),
        ..CaptureOptions::default()
    };
    Ok(api.ctx.capture(answer.body.into(), options).await?.sha256.to_string())
}

fn result_of(photo: Photo, distance: f64) -> StreetLevelImage {
    StreetLevelImage {
        source: "mapillary".to_owned(),
        url: format!("https://www.mapillary.com/app/?pKey={}&focus=photo", photo.id),
        id: photo.id,
        lat: photo.lat,
        lon: photo.lon,
        position_from: photo.position_from,
        distance_m: (distance * 10.0).round() / 10.0,
        compass_angle: photo.compass_angle,
        compass_from: photo.compass_from,
        captured_at: photo.captured_at,
        is_pano: photo.is_pano,
        camera_type: photo.camera_type,
        width: photo.width,
        height: photo.height,
        sequence: photo.sequence,
        creator: photo.creator,
        evidence_sha256: None,
        capture_error: None,
    }
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoStreetLevel;

#[async_trait]
impl Adapter for GeoStreetLevel {
    type Input = StreetLevelInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: StreetLevelInput) -> Result<RunSummary, AdapterError> {
        let token = config_text(ctx, "access_token");
        if token.is_empty() {
            return Err(AdapterError::not_configured(format!(
                "set {} to a Mapillary client token",
                META.requires[0]
            )));
        }
        let api = Api {
            ctx,
            endpoint: config_text(ctx, "endpoint").trim_end_matches('/'),
            token,
            max_bytes: config_int(ctx, "max_answer_bytes")?,
        };
        let captures = usize::try_from(input.capture).unwrap_or(0).min(config_int(ctx, "max_captures")?);
        ctx.progress(5.0, "searching Mapillary").await?;
        let nearby = search(&api, &input).await?;

        let looks_there = |photo: &Photo| match (input.heading, photo.compass_angle) {
            _ if photo.is_pano => true,
            (None, _) => true,
            (Some(heading), Some(angle)) => parse::angle_between(heading, angle) <= input.heading_tolerance,
            (Some(_), None) => false,
        };
        let mut photos: Vec<_> = nearby.photos.into_values().filter(|(p, ..)| looks_there(p)).collect();
        // By id where two are equally far, so a rerun lists them alike.
        photos.sort_by(|(a, da, _), (b, db, _)| da.total_cmp(db).then_with(|| a.id.cmp(&b.id)));
        let found = photos.len();
        photos.truncate(usize::try_from(input.max_results).unwrap_or(0));
        let listed = photos.len();
        let wanted = captures.min(listed);

        let (mut captured, mut failed) = (0_i64, 0_i64);
        // What would meet every further photo too: a used-up quota or a refused token.
        let mut stopped: Option<String> = None;
        for (i, (photo, distance, search_sha256)) in photos.into_iter().enumerate() {
            let mut image = result_of(photo, distance);
            if i < wanted {
                let outcome = match &stopped {
                    Some(reason) => Err(AdapterError::source_unavailable(reason.clone())),
                    None => capture_photo(&api, &input, &image, &search_sha256).await,
                };
                match outcome {
                    Ok(sha256) => {
                        captured += 1;
                        image.evidence_sha256 = Some(sha256);
                    }
                    Err(e) if is_cancelled(&e) => return Err(e),
                    // Not an error of the run: a retry would list the photos already listed again.
                    Err(e) => {
                        failed += 1;
                        ctx.log().info(
                            "streetlevel.capture_failed",
                            &[("id", json!(image.id)), ("reason", json!(e.message))],
                        );
                        if matches!(e.class, ErrorClass::RateLimited | ErrorClass::NotConfigured) {
                            stopped = Some(e.message.clone());
                        }
                        image.capture_error = Some(e.message);
                    }
                }
                #[allow(clippy::cast_precision_loss)] // at most 20 photos
                let pct = 10.0 + (90 * (i + 1)) as f64 / wanted as f64;
                ctx.progress(pct, &format!("photo {} of {wanted}", i + 1)).await?;
            }
            emit_result(ctx, &image).await?;
        }

        let mut message = format!("{found} photos within {} m", input.radius_m);
        if input.heading.is_some() {
            message.push_str(" looking that way");
        }
        if listed < found {
            message.push_str(&format!(", nearest {listed} listed"));
        }
        message.push_str(&format!(", {captured} captured"));
        if failed > 0 {
            message.push_str(&format!(", {failed} could not be fetched"));
        }
        if let Some(reason) = stopped {
            message.push_str(&format!(" ({reason})"));
        }
        match nearby.complete_m {
            Some(radius) if radius < input.radius_m => {
                message.push_str(&format!("; too many photos to list them all beyond {radius} m"));
            }
            Some(_) => {}
            None => message.push_str("; too many photos here to be sure these are the nearest"),
        }
        Ok(RunSummary {
            message,
            results: i64::try_from(listed).unwrap_or(i64::MAX),
            evidence: nearby.answers + captured,
            tool_version: None,
        })
    }
}
