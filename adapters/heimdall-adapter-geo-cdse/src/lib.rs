//! `geo_cdse` (GEO-004, card W1.8): Sentinel satellite images from the Copernicus Data Space
//! Ecosystem.
//!
//! - **search**: the Sentinel-2 (optical) and Sentinel-1 (radar) scenes that touch an area between
//!   two dates, newest first, optical ones up to a cloud cover. The catalogue (STAC) is public, so
//!   this needs no account. The answer is evidence and each scene is a run result with the share of
//!   the area it covers.
//! - **render**: one of those scenes drawn over the area by Sentinel Hub, at 10 m a pixel where the
//!   area allows. The PNG is evidence; its `transform` holds the whole request, script included, and
//!   where the picture lies on the map. This needs the OAuth client of a free Copernicus account and
//!   uses its monthly quota.
//!
//! [`history`] is a second adapter on the same account, `geo_satellite_history` (GEO-005, card W1.9):
//! one place at several dates.
//!
//! Nothing goes to the graph. The adapters were built in Rust; there is no Python reference.

pub mod api;
pub mod area;
pub mod catalogue;
pub mod history;
pub mod input;
pub mod render;
pub mod scene;

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::reqwest::header::HeaderMap;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result, pystr};
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};

use api::{Answer, CATALOGUE, Client, HUB, Payload, Request, Tokens, picture_headers, refusal, send};
use area::{Area, Frame};
pub use catalogue::SentinelScene;
use catalogue::{item_url, parse_scene, parse_search, search_body, tile_url};
pub use history::GeoSatelliteHistory;
pub use input::{CdseInput, RenderInput, SearchInput};
pub use render::SentinelRender;
use render::{HUB_MAX_PX, RENDER_OP, credit, data_share, process_body};
use scene::{Collection, Scene, Style};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_cdse's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoCdse {
    GeoCdse::default()
}

/// The adapter, with the token its runs share.
#[derive(Debug, Clone, Default)]
pub struct GeoCdse {
    tokens: Arc<Tokens>,
}

/// How long the catalogue may take.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(60);
/// How long Sentinel Hub may take to draw a picture.
const RENDER_TIMEOUT: Duration = Duration::from_secs(120);

fn config_text(ctx: &dyn RunContext, key: &str) -> String {
    match ctx.config().get(key) {
        Some(Value::String(text)) => pystr::strip(text).to_owned(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn config_size(ctx: &dyn RunContext, key: &str) -> Result<usize, AdapterError> {
    ctx.config()
        .get(key)
        .and_then(|value| lax::int(value).ok())
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| AdapterError::not_configured(format!("geo_cdse: config {key} is not a size")))
}

fn max_px(ctx: &dyn RunContext) -> Result<u32, AdapterError> {
    Ok(u32::try_from(config_size(ctx, "max_px")?).unwrap_or(u32::MAX).min(HUB_MAX_PX))
}

/// A scene and how to draw it.
struct Drawing<'a> {
    scene: &'a Scene,
    known: &'a SentinelScene,
    /// The evidence that holds the scene's catalogue entry.
    entry_sha256: &'a str,
    style: Style,
    evalscript: String,
    frame: &'a Frame,
}

fn json_capture(name: String, url: &str, transform: Value) -> CaptureOptions {
    CaptureOptions {
        mime: Some("application/json".to_owned()),
        source_url: Some(url.to_owned()),
        original_name: Some(name),
        transform: transform.as_object().cloned(),
        ..CaptureOptions::default()
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn catalogue_request(url: &str, payload: Payload, max_bytes: usize) -> Request<'_> {
    Request { label: CATALOGUE, url, payload, headers: HeaderMap::new(), max_bytes, timeout: SEARCH_TIMEOUT }
}

/// Reads a catalogue answer that must be JSON with status 200.
fn catalogue_json(answer: &Answer) -> Result<Value, AdapterError> {
    match answer.status {
        200 => serde_json::from_slice(&answer.body)
            .map_err(|_| AdapterError::parse_error(format!("{CATALOGUE}: the answer is not JSON"))),
        403 => Err(AdapterError::blocked(refusal(CATALOGUE, answer))),
        _ => Err(AdapterError::parse_error(refusal(CATALOGUE, answer))),
    }
}

impl GeoCdse {
    /// The scenes of one satellite, newest first; its answer becomes evidence. One more than wanted
    /// when there are more.
    async fn scenes(
        ctx: &dyn RunContext,
        input: &SearchInput,
        collection: Collection,
    ) -> Result<Vec<SentinelScene>, AdapterError> {
        let (scenes, _) = Self::ask(ctx, search_body(input, collection), collection, &input.area).await?;
        Ok(scenes)
    }

    /// Sends a search and gives its scenes in the answer's order, with the hash of the answer, which
    /// becomes evidence.
    async fn ask(
        ctx: &dyn RunContext,
        body: Value,
        collection: Collection,
        area: &Area,
    ) -> Result<(Vec<SentinelScene>, String), AdapterError> {
        let stac_url = config_text(ctx, "stac_url");
        let max_bytes = config_size(ctx, "max_bytes")?;
        let url = format!("{}/search", stac_url.trim_end_matches('/'));
        let answer = send(ctx, catalogue_request(&url, Payload::Json(body.clone()), max_bytes)).await?;
        let data = catalogue_json(&answer)?;
        let evidence = ctx
            .capture(
                answer.body.into(),
                json_capture(
                    format!("cdse_search_{}.json", collection.id()),
                    &answer.url,
                    json!({"op": "stac_search", "method": "POST", "request": body}),
                ),
            )
            .await?;
        let (scenes, unread) = parse_search(&data, collection, area, &stac_url)
            .ok_or_else(|| AdapterError::parse_error(format!("{CATALOGUE}: not a search answer")))?;
        if unread > 0 {
            ctx.log().warning(
                "geo_cdse.unread_scenes",
                &[("collection", json!(collection.id())), ("count", json!(unread))],
            );
        }
        Ok((scenes, evidence.sha256.to_string()))
    }

    async fn search(&self, ctx: &dyn RunContext, input: &SearchInput) -> Result<RunSummary, AdapterError> {
        let wanted = usize::try_from(input.max_results).unwrap_or(usize::MAX);
        let (mut counts, mut found, mut failed) = (Vec::new(), Vec::new(), None);
        for (done, collection) in input.collections.iter().copied().enumerate() {
            #[allow(clippy::cast_precision_loss)] // at most two
            let share = done as f64 / input.collections.len() as f64;
            ctx.progress(100.0 * share, &format!("searching {}", collection.title())).await?;
            let mut scenes = match Self::scenes(ctx, input, collection).await {
                Ok(scenes) => scenes,
                // A retry searches every satellite again, and scenes given now would be listed twice.
                Err(e) if e.retryable() => return Err(e),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            };
            let cut = if scenes.len() > wanted { " (the newest; there are more)" } else { "" };
            scenes.truncate(wanted);
            counts.push(format!("{}{cut}", plural(scenes.len(), &format!("{} scene", collection.title()))));
            found.append(&mut scenes);
        }
        for scene in &found {
            emit_result(ctx, scene).await?;
        }
        if let Some(e) = failed {
            return Err(e);
        }
        let results = found.len();
        ctx.progress(100.0, &plural(results, "scene")).await?;
        let mut message = format!("{} from {} to {}", counts.join(", "), input.date_from, input.date_to);
        if input.collections.contains(&Collection::Sentinel2) {
            message += &format!(", optical ones with at most {}% cloud", input.max_cloud);
        }
        Ok(RunSummary {
            message,
            results: i64::try_from(results).unwrap_or(i64::MAX),
            evidence: i64::try_from(input.collections.len()).unwrap_or(i64::MAX),
            tool_version: None,
        })
    }

    /// The operator's OAuth client, or what is missing.
    fn client(ctx: &dyn RunContext) -> Result<Client, AdapterError> {
        let client = Client {
            token_url: config_text(ctx, "token_url"),
            id: config_text(ctx, "client_id"),
            secret: config_text(ctx, "client_secret"),
        };
        if client.id.is_empty() || client.secret.is_empty() {
            return Err(AdapterError::not_configured(
                "rendering needs a free Copernicus Data Space account: set HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID \
                 and HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET (searching works without)",
            ));
        }
        Ok(client)
    }

    /// Asks Sentinel Hub for the picture; a token it refuses is replaced once.
    async fn picture(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        body: &Value,
    ) -> Result<Answer, AdapterError> {
        let url = config_text(ctx, "process_url");
        let max_bytes = config_size(ctx, "max_bytes")?;
        let mut renewed = false;
        loop {
            let headers = picture_headers(self.tokens.bearer(ctx, client).await?);
            let request = Request {
                label: HUB,
                url: &url,
                payload: Payload::Json(body.clone()),
                headers,
                max_bytes,
                timeout: RENDER_TIMEOUT,
            };
            let answer = send(ctx, request).await?;
            match answer.status {
                200 => return Ok(answer),
                401 if !renewed => {
                    self.tokens.forget();
                    renewed = true;
                }
                401 => {
                    self.tokens.forget();
                    return Err(AdapterError::not_configured(refusal(HUB, &answer)));
                }
                // Also what a spent monthly quota answers; asking again would not help.
                402 | 403 => return Err(AdapterError::blocked(refusal(HUB, &answer))),
                _ => return Err(AdapterError::parse_error(refusal(HUB, &answer))),
            }
        }
    }

    /// The scene's catalogue entry, captured, with its evidence hash.
    async fn look_up(
        ctx: &dyn RunContext,
        scene: &Scene,
        bounds: [f64; 4],
    ) -> Result<(SentinelScene, String), AdapterError> {
        let stac_url = config_text(ctx, "stac_url");
        let url = item_url(&stac_url, scene.collection, &scene.id);
        let answer = send(ctx, catalogue_request(&url, Payload::Nothing, 5_000_000)).await?;
        if answer.status == 404 {
            return Err(AdapterError::invalid_input(format!("{CATALOGUE}: there is no scene {}", scene.id)));
        }
        let item = catalogue_json(&answer)?;
        let known = parse_scene(&item, scene.collection, &Area::Bbox(bounds), &stac_url)
            .filter(|known| known.id == scene.id)
            .ok_or_else(|| AdapterError::parse_error(format!("{CATALOGUE}: not the scene asked for")))?;
        let entry = ctx
            .capture(
                answer.body.into(),
                json_capture(
                    format!("{}.json", scene.id),
                    &answer.url,
                    json!({"op": "stac_item", "method": "GET"}),
                ),
            )
            .await?;
        if known.coverage == Some(0.0) {
            return Err(AdapterError::invalid_input("the scene doesn't cover this area"));
        }
        Ok((known, entry.sha256.to_string()))
    }

    /// Draws a scene, captures the picture and gives it with the processing units it cost.
    async fn draw(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        drawing: &Drawing<'_>,
    ) -> Result<(SentinelRender, Option<f64>), AdapterError> {
        let Drawing { scene, known, entry_sha256, style, evalscript, frame } = drawing;
        let body = process_body(scene, frame, evalscript);
        let answer = self.picture(ctx, client, &body).await?;
        let (png, picture_url) = (answer.body, answer.url);
        let units = answer
            .headers
            .get("x-processingunits-spent")
            .and_then(|v| v.to_str().ok()?.parse::<f64>().ok())
            .filter(|u| u.is_finite());
        let (png, share) = {
            let frame = (*frame).clone();
            tokio::task::spawn_blocking(move || {
                let share = data_share(&png, &frame);
                (png, share)
            })
            .await
            .map_err(|_| AdapterError::parse_error(format!("{HUB}: the picture could not be read")))?
        };
        let share = share.map_err(|msg| AdapterError::parse_error(format!("{HUB}: {msg}")))?;
        if share == 0.0 {
            return Err(AdapterError::invalid_input(format!(
                "{HUB} has no data of this scene here; it may not hold the scene yet"
            )));
        }

        let credit = credit(scene);
        let transform: Map<String, Value> = [
            ("op", json!(RENDER_OP)),
            ("method", json!("POST")),
            ("scene_id", json!(scene.id)),
            ("scene_sha256", json!(entry_sha256)),
            ("acquired_at", json!(known.acquired_at)),
            ("style", json!(style)),
            ("bbox", json!(frame.bbox)),
            ("corners", frame.corners()),
            ("resolution_m", json!(frame.resolution_m)),
            ("data_share", json!(share)),
            ("processing_units", json!(units)),
            ("credit", json!(credit)),
            ("request", body),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let picture = ctx
            .capture(
                png.into(),
                CaptureOptions {
                    mime: Some("image/png".to_owned()),
                    source_url: Some(picture_url),
                    original_name: Some(format!("{}_{}.png", scene.id, style.as_str())),
                    transform: Some(transform),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        let render = SentinelRender {
            sha256: picture.sha256.to_string(),
            scene_sha256: (*entry_sha256).to_owned(),
            scene_id: scene.id.clone(),
            collection: scene.collection,
            acquired_at: known.acquired_at.clone(),
            cloud_cover: known.cloud_cover,
            style: *style,
            width: frame.width,
            height: frame.height,
            resolution_m: frame.resolution_m,
            bbox: frame.bbox,
            corners: frame.corners(),
            data_share: share,
            credit,
            tile_url: tile_url(scene),
        };
        Ok((render, units))
    }

    async fn render(&self, ctx: &dyn RunContext, input: &RenderInput) -> Result<RunSummary, AdapterError> {
        // Everything that can be refused is refused before Sentinel Hub is asked: a picture costs quota.
        let client = Self::client(ctx)?;
        let scene = &input.scene;
        let style = input.style.unwrap_or_else(|| scene.default_style());
        let evalscript = scene.evalscript(style).ok_or_else(|| {
            AdapterError::invalid_input(format!("this scene can't be drawn as {}", style.as_str()))
        })?;
        let max_px = max_px(ctx)?;
        let bounds = input.area.bounds();
        let frame =
            Frame::new(bounds, input.resolution_m, scene.native_m(style), max_px).map_err(|too_big| {
                AdapterError::invalid_input(format!(
                    "the area needs more than {max_px} pixels a side at that resolution; \
                     use {} m or coarser, or a smaller area",
                    too_big.finest_m
                ))
            })?;

        ctx.progress(5.0, "looking the scene up").await?;
        let (known, entry_sha256) = Self::look_up(ctx, scene, bounds).await?;
        ctx.progress(20.0, &format!("drawing {}×{} pixels", frame.width, frame.height)).await?;
        let drawing =
            Drawing { scene, known: &known, entry_sha256: &entry_sha256, style, evalscript, frame: &frame };
        let (result, units) = self.draw(ctx, &client, &drawing).await?;
        emit_result(ctx, &result).await?;
        ctx.progress(100.0, "done").await?;
        let mut message = format!(
            "{} of {}, {}×{} pixels at {:.0} m",
            scene.collection.title(),
            scene::zulu(scene.start),
            frame.width,
            frame.height,
            frame.resolution_m
        );
        if result.data_share < 0.995 {
            message += &format!(", data in {:.0}% of it", result.data_share * 100.0);
        }
        if let Some(units) = units {
            message += &format!(", {units:.2} processing units");
        }
        Ok(RunSummary { message, results: 1, evidence: 2, tool_version: None })
    }
}

#[async_trait]
impl Adapter for GeoCdse {
    type Input = CdseInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: CdseInput) -> Result<RunSummary, AdapterError> {
        match &input {
            CdseInput::Search(search) => self.search(ctx, search).await,
            CdseInput::Render(render) => self.render(ctx, render).await,
        }
    }
}
