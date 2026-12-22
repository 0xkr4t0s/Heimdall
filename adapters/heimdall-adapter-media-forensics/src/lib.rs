//! `media_forensics` (W1.7, MV-011): forensic checks of an image in the case, each shown as an
//! overlay image. The results are advisory: they point at places worth a closer look and prove
//! nothing by themselves.
//!
//! | Check | Module | Shows |
//! |-------|--------|-------|
//! | Error levels | [`ela`] | how much each area changes when the image is saved as a JPEG again |
//! | Noise | [`noise`] | areas with more or less fine noise than the rest |
//! | Copied areas | [`clones`] | areas that appear twice in the image |
//! | JPEG history | [`jpeg`], [`ghost`] | the file's compression, and areas saved at a lower quality before |
//!
//! Each overlay is derived PNG evidence (EVD-008) of the image as displayed, so it lines up with it
//! (at the same size up to 4,096 pixels a side, a whole number of times smaller above that); boxes
//! are in the displayed image's pixels, as `media_crop` takes them.

pub mod clones;
mod draw;
pub mod ela;
pub mod ghost;
mod grid;
pub mod jpeg;
pub mod noise;
pub mod picture;

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, Health};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, cancelled,
    emit_result,
};
use heimdall_geoint_types::lax;
use image::RgbImage;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::draw::{NO_READING, heat, tinted};
use crate::picture::{Picture, Rect};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// What the overlays' `transform` names as the tool. Its version is the adapter's.
pub const TOOL: &str = "media_forensics";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_forensics' adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> MediaForensics {
    MediaForensics
}

/// One of the checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    ErrorLevels,
    Noise,
    CopiedAreas,
    JpegHistory,
}

impl Check {
    /// The checks in the order they run, which is also the order of the input's switches.
    pub const ALL: [Self; 4] = [Self::ErrorLevels, Self::Noise, Self::CopiedAreas, Self::JpegHistory];

    /// Its name in the input, the results and `transform`.
    pub fn name(self) -> &'static str {
        match self {
            Self::ErrorLevels => "error_levels",
            Self::Noise => "noise",
            Self::CopiedAreas => "copied_areas",
            Self::JpegHistory => "jpeg_history",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::ErrorLevels => "Error levels",
            Self::Noise => "Noise",
            Self::CopiedAreas => "Copied areas",
            Self::JpegHistory => "JPEG history",
        }
    }

    /// How to read the overlay, and what can mislead.
    fn reading(self) -> &'static str {
        match self {
            Self::ErrorLevels => {
                "Brighter areas change more when the image is saved again. Compare like with like: edges \
                 and texture are always brighter than smooth areas. An area much brighter or darker than \
                 others of the same kind may have been added later. Resaving evens the levels out."
            }
            Self::Noise => {
                "Red areas are noisier than the rest of the image, blue ones quieter, grey ones couldn't \
                 be measured. Fine texture reads as noise, and blur, shadow and strong compression read \
                 as quiet, so look for a border in the noise that no object explains."
            }
            Self::CopiedAreas => {
                "Areas in the same colour match each other almost exactly. Things that repeat by \
                 themselves, such as print, screen graphics and machine-made patterns, match too. Copies that were \
                 turned, mirrored or resized, and copied smooth areas, are not found."
            }
            Self::JpegHistory => {
                "Bright areas were saved as a JPEG at the lower quality before; dark areas were not, or \
                 on another block grid; grey ones are too smooth to tell. Areas with different pasts \
                 come from different images or were edited in between. Cropping or resizing between \
                 the saves erases the trace."
            }
        }
    }
}

const SHA256_PATTERN: &str = "^[0-9a-f]{64}$";

/// The job input: an image of the case, and which checks to run (all, unless told otherwise).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForensicsInput {
    pub image_sha256: String,
    pub error_levels: bool,
    pub noise: bool,
    pub copied_areas: bool,
    pub jpeg_history: bool,
}

impl ForensicsInput {
    /// All checks on one image.
    pub fn all(image_sha256: impl Into<String>) -> Self {
        Self {
            image_sha256: image_sha256.into(),
            error_levels: true,
            noise: true,
            copied_areas: true,
            jpeg_history: true,
        }
    }

    fn wants(&self, check: Check) -> bool {
        match check {
            Check::ErrorLevels => self.error_levels,
            Check::Noise => self.noise,
            Check::CopiedAreas => self.copied_areas,
            Check::JpegHistory => self.jpeg_history,
        }
    }
}

impl AdapterInput for ForensicsInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of ForensicsInput",
            )]);
        };
        let mut errors = Vec::new();
        let image_sha256 = match object.get("image_sha256") {
            None => Err("Field required".to_owned()),
            Some(Value::String(s))
                if s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                Ok(s.clone())
            }
            Some(Value::String(_)) => Err(format!("String should match pattern '{SHA256_PATTERN}'")),
            Some(_) => Err("Input should be a valid string".to_owned()),
        }
        .unwrap_or_else(|message| {
            errors.push(InputError::at("image_sha256", message));
            String::new()
        });
        let [error_levels, noise, copied_areas, jpeg_history] = Check::ALL.map(|check| {
            object.get(check.name()).map_or(Ok(true), lax::boolean).unwrap_or_else(|message| {
                errors.push(InputError::at(check.name(), message));
                false
            })
        });
        let input = Self { image_sha256, error_levels, noise, copied_areas, jpeg_history };
        if errors.is_empty() && !Check::ALL.iter().any(|&check| input.wants(check)) {
            errors.push(InputError::new(Vec::new(), "Choose at least one check"));
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        let switch = |title: &str| json!({"default": true, "title": title, "type": "boolean"});
        json!({
            "properties": {
                "image_sha256": {
                    "description": "An image in this case",
                    "pattern": SHA256_PATTERN,
                    "title": "Image",
                    "type": "string",
                },
                "error_levels": switch("Error levels (ELA)"),
                "noise": switch("Noise map"),
                "copied_areas": switch("Copied areas"),
                "jpeg_history": switch("JPEG quality and earlier saves"),
            },
            "required": ["image_sha256"],
            "title": "ForensicsInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

/// An area a check points at, in pixels of the displayed image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    /// Copied areas share a number: "1a" and "1b".
    pub label: String,
    #[serde(flatten)]
    pub area: Rect,
}

/// One check's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForensicCheck {
    pub check: Check,
    pub title: String,
    pub image_sha256: String,
    /// The overlay, as evidence. None when there is nothing to show.
    pub overlay_sha256: Option<String>,
    /// The displayed image's size, whose pixels `regions` are in.
    pub width: u32,
    pub height: u32,
    /// What was found, in a sentence or two.
    pub summary: String,
    /// How to read the overlay, and what can mislead.
    pub reading: String,
    /// Always true: no check proves that an image was edited, or that it wasn't.
    pub advisory: bool,
    pub regions: Vec<Region>,
    /// The check's numbers.
    pub measurements: Map<String, Value>,
}

/// What a check gives before its overlay is captured.
struct Finding {
    summary: String,
    overlay: Option<RgbImage>,
    regions: Vec<Region>,
    measurements: Value,
    /// The parameters that made the overlay, for `transform`.
    parameters: Value,
}

/// The config, read once a run.
#[derive(Debug, Clone, Copy)]
struct Limits {
    max_pixels: u64,
    ela_quality: u8,
    clone_max_edge: usize,
}

impl Limits {
    fn read(config: &Map<String, Value>) -> Result<Self, AdapterError> {
        let whole = |key: &str, least: u32, most: u32| -> Result<u32, AdapterError> {
            config
                .get(key)
                .and_then(|value| lax::int(value).ok())
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (least..=most).contains(n))
                .ok_or_else(|| {
                    AdapterError::not_configured(format!(
                        "{key} must be a whole number from {least} to {most}"
                    ))
                })
        };
        Ok(Self {
            max_pixels: u64::from(whole("max_pixels", 1, 1_000_000_000)?),
            ela_quality: whole("ela_quality", 1, 100)? as u8,
            clone_max_edge: whole("clone_max_edge", 256, 4096)? as usize,
        })
    }
}

fn percent(share: f32) -> String {
    match share * 100.0 {
        p if p > 0.0 && p < 1.0 => "under 1%".to_owned(),
        p => format!("{p:.0}%"),
    }
}

/// Rounded to two decimals, as results show it.
fn hundredths(value: f32) -> f64 {
    (f64::from(value) * 100.0).round() / 100.0
}

fn error_levels(picture: &Picture, quality: u8) -> Finding {
    let ela = ela::error_levels(picture, quality);
    let measurements = json!({
        "quality": quality,
        "amplification": hundredths(ela.amplification),
        "mean_error": hundredths(ela.mean),
        "percentile_99_error": ela.percentile_99,
        "max_error": ela.max,
    });
    let changes = ela.max > 0;
    Finding {
        summary: if changes {
            format!(
                "Saved again at quality {quality}, a pixel changes by {:.1} on average and by at most {} in \
                 99 of 100. Differences are shown {:.0} times stronger.",
                ela.mean, ela.percentile_99, ela.amplification
            )
        } else {
            format!("Saving the image again at quality {quality} changes nothing.")
        },
        overlay: changes.then_some(ela.overlay),
        regions: Vec::new(),
        parameters: json!({"quality": quality, "amplification": hundredths(ela.amplification)}),
        measurements,
    }
}

fn noise(picture: &Picture) -> Finding {
    let parameters = json!({"cell": noise::CELL});
    let Some(map) = noise::noise_map(picture) else {
        return Finding {
            summary: "The image is black or white all over, so its noise can't be measured.".to_owned(),
            overlay: None,
            regions: Vec::new(),
            measurements: json!({}),
            parameters,
        };
    };
    Finding {
        summary: format!(
            "The usual noise level is {:.1} grey values. {} of the image has less than half of that and {} \
             more than twice as much.",
            map.typical,
            percent(map.share_quiet),
            percent(map.share_loud)
        ),
        measurements: json!({
            "typical_level": hundredths(map.typical),
            "quiet_level": hundredths(map.quiet),
            "loud_level": hundredths(map.loud),
            "share_under_half": hundredths(map.share_quiet),
            "share_over_twice": hundredths(map.share_loud),
        }),
        overlay: Some(map.overlay),
        regions: Vec::new(),
        parameters,
    }
}

fn copied_areas(picture: &Picture, max_edge: usize) -> Finding {
    let found = clones::find(picture, max_edge);
    let pairs = &found.pairs;
    let region = |n: usize, side: char, area: Rect| Region {
        label: format!("{}{side}", n + 1),
        area: picture.displayed(area),
    };
    let parameters = json!({"reduction": found.reduction});
    Finding {
        summary: match pairs.len() {
            0 => "No area was found twice.".to_owned(),
            1 => "One area appears twice.".to_owned(),
            clones::MAX_PAIRS => format!("At least {} pairs of areas match.", clones::MAX_PAIRS),
            n => format!("{n} pairs of areas match."),
        },
        regions: pairs
            .iter()
            .enumerate()
            .flat_map(|(n, pair)| [region(n, 'a', pair.first), region(n, 'b', pair.second)])
            .collect(),
        measurements: json!({
            "pairs": pairs.len(),
            "matching_pixels": pairs.iter().map(|p| p.pixels).collect::<Vec<_>>(),
            "reduction": found.reduction,
        }),
        overlay: found.overlay,
        parameters,
    }
}

fn jpeg_history(picture: &Picture, raw: &[u8]) -> Finding {
    let file = if picture.format == image::ImageFormat::Jpeg { jpeg::quantisation(raw) } else { None };
    let mut summary = match &file {
        Some(q) if q.standard_tables => format!("This JPEG was saved at quality {}.", q.quality),
        Some(q) => format!(
            "This JPEG uses its own quantisation tables, as cameras and some editors do, near quality {}.",
            q.quality
        ),
        None if picture.format == image::ImageFormat::Jpeg => {
            "The file's quantisation tables can't be read.".to_owned()
        }
        None => "The file isn't a JPEG.".to_owned(),
    };
    let ghost = ghost::find(picture, file.as_ref().map(|q| q.quality));
    let mut measurements = Map::new();
    measurements.insert("quantisation".to_owned(), json!(file));
    let mut parameters = json!({});
    let mut regions = Vec::new();
    let mut overlay = None;
    if let Some(ghost) = &ghost {
        let odd = ghost.odd_areas();
        summary.push_str(&match (odd.len(), ghost.share > 0.5) {
            (0, true) => format!(" The whole image was saved at about quality {} before.", ghost.quality),
            (0, false) => format!(
                " {} of what can be read was saved at about quality {} before; for the rest it isn't clear.",
                percent(ghost.share),
                ghost.quality
            ),
            (n, _) => format!(
                " {} of what can be read was saved at about quality {} before, and {} from the rest.",
                percent(ghost.share),
                ghost.quality,
                if n == 1 { "one area differs".to_owned() } else { format!("{n} areas differ") }
            ),
        });
        regions = odd
            .iter()
            .enumerate()
            .map(|(n, area)| Region {
                label: (n + 1).to_string(),
                area: picture.displayed(ghost::in_pixels(area.bounds)),
            })
            .collect();
        measurements.insert(
            "ghost".to_owned(),
            json!({
                "quality": ghost.quality,
                "share": hundredths(ghost.share),
                "mixed": ghost.mixed(),
            }),
        );
        parameters = json!({"quality": ghost.quality});
        overlay = Some(ghost_overlay(picture, ghost));
    } else {
        summary.push_str(" No trace of an earlier save at a lower quality was found.");
        measurements.insert("ghost".to_owned(), Value::Null);
    }
    Finding { summary, overlay, regions, measurements: Value::Object(measurements), parameters }
}

fn ghost_overlay(picture: &Picture, ghost: &ghost::Ghost) -> RgbImage {
    let down = ghost.depth.len() / ghost.across;
    tinted(picture, 0.7, |x, y| {
        let block = (y / 8).min(down - 1) * ghost.across + (x / 8).min(ghost.across - 1);
        Some(ghost.depth[block].map_or(NO_READING, heat))
    })
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaForensics;

impl MediaForensics {
    /// Runs `work` off the async threads, giving up on it when the run is cancelled.
    async fn compute<T: Send + 'static>(
        ctx: &dyn RunContext,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, AdapterError> {
        if ctx.cancelled().is_set() {
            return Err(cancelled());
        }
        tokio::select! {
            done = tokio::task::spawn_blocking(work) => {
                Ok(done.unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic())))
            }
            () = ctx.cancelled().wait() => Err(cancelled()),
        }
    }
}

#[async_trait]
impl Adapter for MediaForensics {
    type Input = ForensicsInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ForensicsInput) -> Result<RunSummary, AdapterError> {
        let limits = Limits::read(ctx.config())?;
        let sha = &input.image_sha256;
        let short: String = sha.chars().take(12).collect();
        let Some(source) = ctx.read_evidence(sha).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        if !source.reference.mime.starts_with("image/") {
            return Err(AdapterError::invalid_input(format!(
                "evidence {short}… is {}, not an image",
                source.reference.mime
            )));
        }
        ctx.rate().acquire().await?;
        let raw = tokio::fs::read(&source.path)
            .await
            .map_err(|err| AdapterError::parse_error(format!("can't read evidence {short}…: {err}")))?;
        let raw = Arc::new(raw);
        let bytes = Arc::clone(&raw);
        let picture = Self::compute(ctx, move || Picture::open(&bytes, limits.max_pixels))
            .await?
            .map_err(AdapterError::invalid_input)?;
        let picture = Arc::new(picture);
        let (width, height) = picture.displayed_size();

        let checks: Vec<Check> = Check::ALL.into_iter().filter(|&check| input.wants(check)).collect();
        let mut overlays = 0;
        for (done, &check) in checks.iter().enumerate() {
            let at = 100.0 * done as f64 / checks.len() as f64;
            ctx.progress(at, &format!("Checking: {}", check.title().to_lowercase())).await?;
            let (examined, raw) = (Arc::clone(&picture), Arc::clone(&raw));
            let (finding, png) = Self::compute(ctx, move || {
                let mut finding = match check {
                    Check::ErrorLevels => error_levels(&examined, limits.ela_quality),
                    Check::Noise => noise(&examined),
                    Check::CopiedAreas => copied_areas(&examined, limits.clone_max_edge),
                    Check::JpegHistory => jpeg_history(&examined, &raw),
                };
                let png = finding.overlay.take().map(|overlay| examined.overlay_png(overlay)).transpose();
                (finding, png)
            })
            .await?;
            let overlay_sha256 = match png.map_err(AdapterError::parse_error)? {
                None => None,
                Some(png) => {
                    let transform = Map::from_iter([
                        ("op".to_owned(), json!("forensics")),
                        ("check".to_owned(), json!(check.name())),
                        ("tool".to_owned(), json!(TOOL)),
                        ("tool_version".to_owned(), json!(META.version)),
                        ("parameters".to_owned(), finding.parameters),
                        ("reduction".to_owned(), json!(picture.overlay_reduction())),
                    ]);
                    let options = CaptureOptions {
                        mime: Some("image/png".to_owned()),
                        derived_from: Some(sha.clone()),
                        original_name: Some(format!("{}_{short}.png", check.name())),
                        transform: Some(transform),
                        ..CaptureOptions::default()
                    };
                    overlays += 1;
                    Some(ctx.capture(CaptureData::Bytes(png), options).await?.sha256.to_string())
                }
            };
            let Value::Object(measurements) = finding.measurements else {
                unreachable!("every check gives its measurements as an object")
            };
            let result = ForensicCheck {
                check,
                title: check.title().to_owned(),
                image_sha256: sha.clone(),
                overlay_sha256,
                width,
                height,
                summary: finding.summary,
                reading: check.reading().to_owned(),
                advisory: true,
                regions: finding.regions,
                measurements,
            };
            emit_result(ctx, &result).await?;
        }
        ctx.progress(100.0, "Done").await?;
        Ok(RunSummary {
            message: format!(
                "{} check{} (advisory), {overlays} overlay{}",
                checks.len(),
                if checks.len() == 1 { "" } else { "s" },
                if overlays == 1 { "" } else { "s" }
            ),
            results: checks.len() as _,
            evidence: overlays,
            tool_version: Some(format!("{TOOL} {}", META.version)),
        })
    }

    async fn healthcheck(&self, _ctx: &dyn RunContext) -> Health {
        Health { ok: true, detail: Some(format!("{TOOL} {}", META.version)) }
    }
}
