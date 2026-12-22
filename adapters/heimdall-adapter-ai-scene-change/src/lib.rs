//! `ai_scene_change` (GEO-031, AI-002; card Q10a): two satellite pictures of one place from different
//! days, and what changed between them.
//!
//! The input names two pictures of the case that `geo_cdse` or `geo_satellite_history` drew. Their
//! dates, area and scale come from what was recorded when they were captured. The case's vision model
//! sees both at one size with one tone curve ([`shown`]) and answers with `changed`,
//! `no_visible_change` or `cant_tell`. Every change has a box and says what each picture shows
//! there; what can't be tied to both pictures is dropped ([`reply`]).
//!
//! One model call, one result. It captures nothing and writes nothing to the graph. The model isn't
//! told where the place is, so that it reports what it sees and not what it remembers of a place in the
//! news.

pub mod picture;
pub mod reply;
pub mod shown;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{LlmImage, LlmSession, structured};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
};
use heimdall_core::evidence::Sha256Hex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use picture::{Picture, Side};
use reply::{Change, ChangeReply, Hidden, Reading, Verdict};
use shown::Shown;

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The prompt file.
pub const PROMPT: &str = "scene_change";
/// Below this share of the place with data in both pictures, the model isn't asked.
const MIN_SHARED: f64 = 0.05;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_scene_change's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> AiSceneChange {
    AiSceneChange
}

// ---------- the input ----------

/// The job input: two satellite pictures of the case, in either order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SceneChangeInput {
    pub before_sha256: String,
    pub after_sha256: String,
}

impl AdapterInput for SceneChangeInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            let msg = "Input should be a valid dictionary or instance of SceneChangeInput";
            return Err(vec![InputError::new(Vec::new(), msg)]);
        };
        let mut errors = Vec::new();
        let mut hash = |name: &str| {
            let read = match object.get(name) {
                None | Some(Value::Null) => Err("Field required"),
                Some(Value::String(text)) => text
                    .parse::<Sha256Hex>()
                    .map(String::from)
                    .map_err(|_| "String should match pattern '^[0-9a-f]{64}$'"),
                Some(_) => Err("Input should be a valid string"),
            };
            read.map_err(|msg| errors.push(InputError::at(name, msg))).unwrap_or_default()
        };
        let input = Self { before_sha256: hash("before_sha256"), after_sha256: hash("after_sha256") };
        if errors.is_empty() && input.before_sha256 == input.after_sha256 {
            errors.push(InputError::at("after_sha256", "Value error, this is the same picture"));
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        let picture = |title: &str| json!({"type": "string", "pattern": "^[0-9a-f]{64}$", "title": title, "description": "SHA-256 of a satellite picture in this case"});
        json!({
            "title": "SceneChangeInput",
            "type": "object",
            "description": "Two pictures of the same area in the same style, drawn by geo_satellite_history or geo_cdse.",
            "properties": {"before_sha256": picture("Before"), "after_sha256": picture("After")},
            "required": ["before_sha256", "after_sha256"],
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

// ---------- the result ----------

/// What changed between the two pictures.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SceneChange {
    pub verdict: Verdict,
    /// Why the verdict isn't the model's own; None when it is.
    pub verdict_note: Option<String>,
    /// The model's words.
    pub summary: String,
    /// Surest first.
    pub changes: Vec<Change>,
    /// Differences that are only season, light, weather or tide.
    pub not_counted: Vec<String>,
    /// Ground one of the pictures doesn't show.
    pub hidden: Vec<Hidden>,
    /// The share of the place that can't be compared, 0 to 1.
    pub hidden_share: f64,
    /// What the model named and the checks refused.
    pub dropped: Vec<String>,
    /// The earlier picture.
    pub before: Side,
    pub after: Side,
    pub days_apart: i64,
    /// West, south, east, north.
    pub bbox: [f64; 4],
    /// Ground metres of the finest detail the model could see.
    pub detail_m: f64,
    /// The brightness curve both pictures were shown with; 1 is as they are.
    pub gamma: f64,
    /// None when the model wasn't asked.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
}

// ---------- the question ----------

/// The adapter's `[config]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub sure: f64,
    pub max_hidden: f64,
    /// None: the latest.
    pub prompt_version: Option<i64>,
}

impl Settings {
    pub fn read(config: &Map<String, Value>) -> Result<Self, AdapterError> {
        let wrong = |key: &str, what: &str| {
            AdapterError::not_configured(format!("ai_scene_change: config {key} is not {what}"))
        };
        let share = |key: &str| {
            let value = config.get(key).and_then(Value::as_f64);
            value.filter(|v| (0.0..=1.0).contains(v)).ok_or_else(|| wrong(key, "a number from 0 to 1"))
        };
        let version = config.get("prompt_version").and_then(Value::as_i64).filter(|v| *v >= 0);
        let version = version.ok_or_else(|| wrong("prompt_version", "a version"))?;
        Ok(Self {
            sure: share("sure")?,
            max_hidden: share("max_hidden")?,
            prompt_version: (version > 0).then_some(version),
        })
    }
}

/// How to read a style, for the prompt.
fn style_text(style: &str) -> &'static str {
    match style {
        "true_color" => "natural colour, as the eye would see it",
        "false_color" => {
            "false colour: near infrared shown as red, so living plants are bright red, bare ground and buildings grey or tan, water dark"
        }
        "swir" => {
            "short-wave infrared, near infrared and red: living plants green, burnt ground dark red or brown, fire bright orange, water black"
        }
        "radar" => {
            "radar, not light: buildings and ships bright, open water dark, speckle everywhere. Clouds and daylight don't show; wind roughens water and rain or thaw darkens fields"
        }
        "radar_gray" => {
            "radar in grey, not light: buildings and ships bright, open water dark, speckle everywhere. Clouds and daylight don't show; wind roughens water and rain or thaw darkens fields"
        }
        _ => "a satellite picture",
    }
}

/// Metres for the prompt: whole numbers.
fn metres(value: f64) -> String {
    format!("{value:.0}")
}

/// The prompt's values. The place itself is left out; its latitude, to the degree, says which season a
/// date falls in.
fn values(before: &Picture, after: &Picture, shown: &Shown, days: i64) -> BTreeMap<String, String> {
    let day = |at: OffsetDateTime| at.to_offset(time::UtcOffset::UTC).date().to_string();
    let middle = f64::midpoint(before.bbox[1], before.bbox[3]);
    let half = if middle < 0.0 { "south" } else { "north" };
    let empty = shown.empty.map(|share| format!("{:.0}%", share * 100.0));
    let [across, down] = shown.size_m([0.0, 0.0, 1.0, 1.0]);
    [
        ("before_date", day(before.at)),
        ("after_date", day(after.at)),
        ("days", days.to_string()),
        ("latitude", format!("{:.0} degrees {half}", middle.abs())),
        ("style", style_text(&before.side.style).to_owned()),
        ("width", shown.width.to_string()),
        ("height", shown.height.to_string()),
        ("across_m", metres(across)),
        ("down_m", metres(down)),
        ("detail_m", metres(shown.detail_m)),
        ("smallest_m", metres(shown.detail_m * 3.0)),
        ("detail_px", format!("{:.1}", shown.detail_m / shown.shown_m)),
        ("before_empty", empty[0].clone()),
        ("after_empty", empty[1].clone()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}

/// Compares two pictures with `llm`: everything the adapter does between reading its evidence and
/// writing its result, so that the check on pairs with known answers asks exactly what a job asks.
pub async fn compare(
    llm: &dyn LlmSession,
    a: Picture,
    b: Picture,
    settings: Settings,
) -> Result<SceneChange, AdapterError> {
    let (before, after) = picture::pair(a, b)?;
    let limits = llm.image_limits().await?;
    let (before, after, shown) = tokio::task::spawn_blocking(move || {
        let shown = shown::prepare(&before, &after, limits);
        (before, after, shown)
    })
    .await
    .map_err(|e| AdapterError::parse_error(format!("the pictures could not be drawn: {e}")))?;
    let shown = shown?;
    let days_apart = (after.at - before.at).whole_days();
    let shared = 1.0 - shown.hidden_share(&[]);

    let (reading, provenance) = if shared < MIN_SHARED {
        let note = "the pictures have almost no data of the same ground";
        let reading = Reading {
            verdict: Verdict::CantTell,
            verdict_note: Some(note.to_owned()),
            summary: String::new(),
            changes: Vec::new(),
            not_counted: Vec::new(),
            hidden: Vec::new(),
            hidden_share: 1.0 - shared,
            dropped: Vec::new(),
        };
        (reading, BTreeMap::new())
    } else {
        let images = [("before", &shown.before_png), ("after", &shown.after_png)]
            .map(|(label, png)| LlmImage { label: label.to_owned(), data: png.clone() });
        let values = values(&before, &after, &shown, days_apart);
        let reply =
            structured::<ChangeReply>(llm, PROMPT, images.into(), settings.prompt_version, values).await?;
        let reading = reply::read(&reply.data, &shown, settings.sure, settings.max_hidden);
        (reading, reply.provenance)
    };
    let from = |key: &str| provenance.get(key).cloned();
    Ok(SceneChange {
        verdict: reading.verdict,
        verdict_note: reading.verdict_note,
        summary: reading.summary,
        changes: reading.changes,
        not_counted: reading.not_counted,
        hidden: reading.hidden,
        hidden_share: reading.hidden_share,
        dropped: reading.dropped,
        bbox: before.bbox,
        before: before.side,
        after: after.side,
        days_apart,
        detail_m: shown.detail_m,
        gamma: shown.gamma,
        provider: from("provider"),
        model: from("model"),
        prompt: from("prompt"),
    })
}

// ---------- the adapter ----------

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiSceneChange;

/// One line for the job list.
fn message(result: &SceneChange) -> String {
    let days = [&result.before, &result.after].map(|s| s.acquired_at.get(..10).unwrap_or_default());
    let between = format!("between {} and {}", days[0], days[1]);
    match result.verdict {
        Verdict::Changed if result.changes.len() == 1 => format!("1 change {between}"),
        Verdict::Changed => format!("{} changes {between}", result.changes.len()),
        Verdict::NoVisibleChange => format!("No visible change {between}"),
        Verdict::CantTell => format!("Can't tell what changed {between}"),
    }
}

#[async_trait]
impl Adapter for AiSceneChange {
    type Input = SceneChangeInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: SceneChangeInput) -> Result<RunSummary, AdapterError> {
        let settings = Settings::read(ctx.config())?;
        let a = picture::read(ctx, &input.before_sha256).await?;
        let b = picture::read(ctx, &input.after_sha256).await?;
        // Fails here when the case's policy allows no model.
        let llm = ctx.llm()?;
        if !llm.vision().await? {
            return Err(AdapterError::not_configured(
                "the case's model can't take images; a local one is set with HEIMDALL_AI__OLLAMA_VISION_MODEL",
            ));
        }
        if ctx.cancelled().is_set() {
            return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
        }
        ctx.progress(20.0, "Comparing the two pictures").await?;
        let result = compare(llm, a, b, settings).await?;
        if !result.dropped.is_empty() {
            ctx.log().warning("scene_change.dropped", &[("items", json!(result.dropped))]);
        }
        emit_result(ctx, &result).await?;
        Ok(RunSummary { message: message(&result), results: 1, ..RunSummary::default() })
    }
}
