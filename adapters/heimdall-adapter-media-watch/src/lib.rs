//! `media_watch` (MV-020): a chosen stretch of a video or recording as pictures, for a model that takes
//! no video or sound, and for a person who wants the stretch at a glance.
//!
//! | Result | Shows |
//! |--------|-------|
//! | [`FrameSheet`] | frames spread evenly over the stretch, each with its time; a single frame comes at full size |
//! | [`SoundPicture`] | the sound as a spectrogram with its time axis, and the loudest moments in numbers |
//! | [`SoundClip`] | the sound itself as a WAV file, for a model that hears (AI-018) |
//!
//! Whoever looks starts wide and then asks for a shorter stretch around what they saw. All of them are
//! derived evidence (EVD-008). Everything runs locally, through ffmpeg.

pub mod parse;
pub mod sheet;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, Health};
use heimdall_adapter_sdk::tool_kit::{self, ToolOptions, ToolRun};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, cancelled,
    emit_result, tool_env,
};
use heimdall_geoint_types::lax;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageFormat, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

pub use parse::{Level, Probe};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// The most frames on one sheet; with more, each is too small to make anything out.
pub const MAX_FRAMES: u32 = 36;
const DEFAULT_FRAMES: u32 = 12;
/// No frame is read wider than a whole sheet can be.
const SHEET_WIDTH: u32 = 1568;
const SHEET_QUALITY: u8 = 90;
/// A shorter stretch has no sound worth drawing.
const MIN_SOUND_S: f64 = 0.1;
/// Two reads that come to the same frame are within this of each other.
const SAME_FRAME_S: f64 = 0.0005;
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const SHA256_PATTERN: &str = "^[0-9a-f]{64}$";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_watch's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> MediaWatch {
    MediaWatch::default()
}

/// The job input: the file, the stretch, and what to make of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WatchInput {
    pub media_sha256: String,
    pub start_s: f64,
    /// The end of the file when left out.
    pub end_s: Option<f64>,
    /// 0 for none.
    pub frames: u32,
    pub sound: bool,
    /// Save the sound itself.
    pub clip: bool,
}

impl WatchInput {
    /// The whole file, with the usual number of frames and its sound.
    pub fn whole(media_sha256: impl Into<String>) -> Self {
        Self {
            media_sha256: media_sha256.into(),
            start_s: 0.0,
            end_s: None,
            frames: DEFAULT_FRAMES,
            sound: true,
            clip: false,
        }
    }
}

fn seconds(value: &Value) -> Result<f64, String> {
    match lax::float(value)? {
        s if !s.is_finite() => Err("Input should be a finite number".to_owned()),
        s if s < 0.0 => Err("Input should be greater than or equal to 0".to_owned()),
        s => Ok(s),
    }
}

impl AdapterInput for WatchInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of WatchInput",
            )]);
        };
        let mut errors = Vec::new();
        let mut input = Self::whole("");
        match object.get("media_sha256") {
            None => errors.push(InputError::at("media_sha256", "Field required")),
            Some(Value::String(s))
                if s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                input.media_sha256.clone_from(s);
            }
            Some(Value::String(_)) => errors.push(InputError::at(
                "media_sha256",
                format!("String should match pattern '{SHA256_PATTERN}'"),
            )),
            Some(_) => errors.push(InputError::at("media_sha256", "Input should be a valid string")),
        }
        match object.get("start_s").map(seconds) {
            Some(Ok(start)) => input.start_s = start,
            Some(Err(message)) => errors.push(InputError::at("start_s", message)),
            None => {}
        }
        match object.get("end_s").filter(|v| !v.is_null()).map(seconds) {
            Some(Ok(end)) => input.end_s = Some(end),
            Some(Err(message)) => errors.push(InputError::at("end_s", message)),
            None => {}
        }
        match object.get("frames").map(lax::int) {
            Some(Ok(n)) => match u32::try_from(n) {
                Ok(n) if n <= MAX_FRAMES => input.frames = n,
                Ok(_) => errors.push(InputError::at(
                    "frames",
                    format!("Input should be less than or equal to {MAX_FRAMES}"),
                )),
                Err(_) => {
                    errors.push(InputError::at("frames", format!("Input should be from 0 to {MAX_FRAMES}")))
                }
            },
            Some(Err(message)) => errors.push(InputError::at("frames", message)),
            None => {}
        }
        match object.get("sound").map(lax::boolean) {
            Some(Ok(sound)) => input.sound = sound,
            Some(Err(message)) => errors.push(InputError::at("sound", message)),
            None => {}
        }
        match object.get("clip").map(lax::boolean) {
            Some(Ok(clip)) => input.clip = clip,
            Some(Err(message)) => errors.push(InputError::at("clip", message)),
            None => {}
        }
        if errors.is_empty() && input.end_s.is_some_and(|end| end <= input.start_s) {
            errors.push(InputError::at("end_s", "The end should come after the start"));
        }
        if errors.is_empty() && input.frames == 0 && !input.sound && !input.clip {
            errors.push(InputError::new(Vec::new(), "Choose frames, the sound, or both"));
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "media_sha256": {
                    "description": "A video or recording in this case",
                    "pattern": SHA256_PATTERN,
                    "title": "Video or recording",
                    "type": "string",
                },
                "start_s": {
                    "default": 0.0,
                    "description": "Where to start looking, in seconds from the beginning",
                    "minimum": 0,
                    "title": "Start (s)",
                    "type": "number",
                },
                "end_s": {
                    "anyOf": [{"minimum": 0, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "description": "Where to stop; empty for the end of the file",
                    "title": "End (s)",
                },
                "frames": {
                    "default": DEFAULT_FRAMES,
                    "description": "How many frames to spread over the stretch. Fewer are shown larger, and 1 gives the frame at the start at full size. 0 for none",
                    "maximum": MAX_FRAMES,
                    "minimum": 0,
                    "title": "Frames",
                    "type": "integer",
                },
                "sound": {
                    "default": true,
                    "description": "Draw the sound as a picture: time from left to right, low to high tones from bottom to top, brighter is louder",
                    "title": "Sound",
                    "type": "boolean",
                },
                "clip": {
                    "default": false,
                    "description": "Save the sound itself as a recording, for an AI that can listen",
                    "title": "Recording",
                    "type": "boolean",
                },
            },
            "required": ["media_sha256"],
            "title": "WatchInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

/// Frames of the stretch on one picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameSheet {
    /// The sheet's evidence item, or the frame's when there is one.
    pub sheet_sha256: String,
    pub media_sha256: String,
    pub start_s: f64,
    pub end_s: f64,
    /// The time of each frame in the file, row by row from the top left.
    pub times_s: Vec<f64>,
    pub columns: u32,
    pub rows: u32,
    pub width: u32,
    pub height: u32,
}

/// The sound of the stretch as a picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundPicture {
    pub picture_sha256: String,
    pub media_sha256: String,
    pub start_s: f64,
    pub end_s: f64,
    /// The highest tone the picture shows.
    pub max_hz: u32,
    /// The loudest moments, in the order they come.
    pub loudest: Vec<Level>,
    /// The share of the stretch without sound, 0 to 1.
    pub silent_share: f64,
    pub width: u32,
    pub height: u32,
}

/// The sound of the stretch as a recording of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundClip {
    pub clip_sha256: String,
    pub media_sha256: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// The stretch, once the file's length is known.
#[derive(Debug, Clone, Copy)]
struct Stretch {
    start_s: f64,
    end_s: f64,
}

impl Stretch {
    fn of(input: &WatchInput, duration_s: Option<f64>) -> Result<Self, AdapterError> {
        let start_s = input.start_s;
        let end_s = match (input.end_s, duration_s) {
            (Some(end), Some(duration)) => end.min(duration),
            (Some(end), None) => end,
            (None, Some(duration)) => duration,
            (None, None) => {
                return Err(AdapterError::invalid_input("the file doesn't say how long it is; give an end"));
            }
        };
        if start_s >= end_s {
            return Err(AdapterError::invalid_input(format!(
                "the start is beyond the end of the file, which is {} long",
                parse::clock(end_s)
            )));
        }
        Ok(Self { start_s, end_s })
    }

    fn span_s(&self) -> f64 {
        self.end_s - self.start_s
    }
}

/// The tools and the file they read, for one run.
struct Bench<'a> {
    ctx: &'a dyn RunContext,
    options: ToolOptions,
    ffmpeg: String,
    ffprobe: String,
    max_sound_s: f64,
    version: String,
    media: String,
    media_sha256: String,
}

fn setting<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a str, AdapterError> {
    ctx.config()
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AdapterError::not_configured(format!("{key} must be the name of a program")))
}

fn broken(what: &str, err: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(format!("{what}: {err}"))
}

/// The end of what a tool complained about.
fn complaint(run: &ToolRun) -> String {
    let text = run.stderr_tail.trim();
    let skip = text.chars().count().saturating_sub(300);
    text.chars().skip(skip).collect()
}

/// Runs `work` off the async threads.
async fn compute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, AdapterError> {
    tokio::task::spawn_blocking(work).await.map_err(|err| broken("drawing failed", err))
}

fn read_picture(path: &Path) -> Result<RgbImage, AdapterError> {
    let open = || image::ImageReader::open(path)?.with_guessed_format()?.decode();
    open().map(|picture| picture.to_rgb8()).map_err(|err| broken("can't read ffmpeg's picture", err))
}

impl Bench<'_> {
    async fn tool(&self, argv: &[String]) -> Result<ToolRun, AdapterError> {
        let run = tool_kit::run_tool(self.ctx, argv, &self.options).await?;
        if run.cancelled { Err(cancelled()) } else { Ok(run) }
    }

    async fn probe(&self) -> Result<Probe, AdapterError> {
        let run = self.tool(&parse::probe_argv(&self.ffprobe, &self.media)).await?;
        if run.returncode != 0 {
            return Err(AdapterError::invalid_input(format!(
                "ffprobe can't read this file: {}",
                complaint(&run)
            )));
        }
        parse::read_probe(&run.stdout_tail)
            .ok_or_else(|| AdapterError::parse_error("unexpected ffprobe output"))
    }

    async fn capture(
        &self,
        picture: Vec<u8>,
        mime: &str,
        name: String,
        op: &str,
        about: Value,
    ) -> Result<String, AdapterError> {
        let mut transform = Map::from_iter([
            ("op".to_owned(), json!(op)),
            ("tool".to_owned(), json!("ffmpeg")),
            ("tool_version".to_owned(), json!(self.version)),
        ]);
        if let Value::Object(about) = about {
            transform.extend(about);
        }
        let options = CaptureOptions {
            mime: Some(mime.to_owned()),
            derived_from: Some(self.media_sha256.clone()),
            original_name: Some(name),
            transform: Some(transform),
            ..CaptureOptions::default()
        };
        Ok(self.ctx.capture(CaptureData::Bytes(picture), options).await?.sha256.to_string())
    }

    /// The frames of the stretch. A moment after the last frame gives none, and one frame that covers
    /// several moments is taken once.
    async fn frames(
        &self,
        stretch: Stretch,
        frames: u32,
        preroll_s: f64,
    ) -> Result<Option<FrameSheet>, AdapterError> {
        let scratch = self.ctx.scratch_dir()?;
        let moments = parse::moments(stretch.start_s, stretch.end_s, frames);
        let width = (frames > 1).then_some(SHEET_WIDTH);
        let mut taken: Vec<(f64, std::path::PathBuf)> = Vec::new();
        for (n, &at_s) in moments.iter().enumerate() {
            let done = 80.0 * n as f64 / moments.len() as f64;
            self.ctx.progress(5.0 + done, &format!("Frame {} of {}", n + 1, moments.len())).await?;
            let out = scratch.join(format!("frame_{n:02}.jpg"));
            let argv =
                parse::frame_argv(&self.ffmpeg, &self.media, at_s, preroll_s, width, &out.to_string_lossy());
            let run = self.tool(&argv).await?;
            let time = parse::frame_time(&run.stderr_tail).map(|t| parse::round(t, 1000.0));
            let (Some(time_s), true) = (time, out.is_file()) else {
                // Some versions fail when nothing is left to read, others end well without a frame.
                if n == 0 && run.returncode != 0 {
                    return Err(AdapterError::parse_error(format!("ffmpeg failed: {}", complaint(&run))));
                }
                continue;
            };
            // The frame after a moment can lie past the stretch, but a stretch always gets one.
            if taken.last().is_none_or(|(last, _)| time_s - last > SAME_FRAME_S && time_s < stretch.end_s) {
                taken.push((time_s, out));
            }
        }
        if taken.is_empty() {
            return Ok(None);
        }
        let times_s: Vec<f64> = taken.iter().map(|(time, _)| *time).collect();
        let short = &self.media_sha256[..12];
        let (sheet_sha256, layout, (width, height)) = if frames == 1 {
            let path = taken.remove(0).1;
            let (size, raw) = compute(move || {
                let size =
                    image::image_dimensions(&path).map_err(|err| broken("can't read the frame", err))?;
                let raw = std::fs::read(&path).map_err(|err| broken("can't read the frame", err))?;
                Ok::<_, AdapterError>((size, raw))
            })
            .await??;
            // A frame like those of `media_keyframes`, so everything that takes one takes this.
            let about = json!({"timestamp_s": times_s[0], "reason": "chosen"});
            let name = format!("frame_{:010.3}s.jpg", times_s[0]);
            (self.capture(raw, "image/jpeg", name, "keyframe", about).await?, (1, 1), size)
        } else {
            let (raw, layout, size) = compute(move || {
                let frames: Vec<(f64, RgbImage)> = taken
                    .iter()
                    .map(|(time, path)| Ok((*time, read_picture(path)?)))
                    .collect::<Result<_, AdapterError>>()?;
                let (sheet, layout) = sheet::frame_sheet(&frames);
                let mut raw = Vec::new();
                sheet
                    .write_with_encoder(JpegEncoder::new_with_quality(&mut raw, SHEET_QUALITY))
                    .map_err(|err| broken("can't write the sheet", err))?;
                Ok::<_, AdapterError>((raw, (layout.columns, layout.rows), sheet.dimensions()))
            })
            .await??;
            let about = json!({"start_s": stretch.start_s, "end_s": stretch.end_s, "times_s": times_s});
            let name = format!("frames_{short}_{:.1}-{:.1}s.jpg", stretch.start_s, stretch.end_s);
            (self.capture(raw, "image/jpeg", name, "frame_sheet", about).await?, layout, size)
        };
        Ok(Some(FrameSheet {
            sheet_sha256,
            media_sha256: self.media_sha256.clone(),
            start_s: stretch.start_s,
            end_s: stretch.end_s,
            times_s,
            columns: layout.0,
            rows: layout.1,
            width,
            height,
        }))
    }

    async fn sound(&self, stretch: Stretch, preroll_s: f64) -> Result<SoundPicture, AdapterError> {
        self.ctx.progress(88.0, "Drawing the sound").await?;
        let scratch = self.ctx.scratch_dir()?;
        let (log, out) = (scratch.join("levels.txt"), scratch.join("sound.png"));
        let argv = parse::sound_argv(
            &self.ffmpeg,
            &self.media,
            (stretch.start_s, stretch.span_s()),
            preroll_s,
            sheet::PLOT,
            &log.to_string_lossy(),
            &out.to_string_lossy(),
        );
        let run = self.tool(&argv).await?;
        if run.returncode != 0 {
            return Err(AdapterError::parse_error(format!("ffmpeg failed: {}", complaint(&run))));
        }
        let max_hz = parse::SAMPLE_RATE / 2;
        let (raw, (width, height), levels) = compute(move || {
            let log =
                std::fs::read_to_string(&log).map_err(|err| broken("can't read the sound's levels", err))?;
            let levels = parse::read_levels(&log, stretch.start_s);
            let plot = read_picture(&out)?;
            let picture = sheet::sound_picture(&plot, stretch.start_s, stretch.span_s(), max_hz / 1000);
            let mut raw = Cursor::new(Vec::new());
            picture
                .write_to(&mut raw, ImageFormat::Png)
                .map_err(|err| broken("can't write the sound picture", err))?;
            Ok::<_, AdapterError>((raw.into_inner(), picture.dimensions(), levels))
        })
        .await??;
        let about = json!({"start_s": stretch.start_s, "end_s": stretch.end_s, "max_hz": max_hz});
        let short = &self.media_sha256[..12];
        let name = format!("sound_{short}_{:.1}-{:.1}s.png", stretch.start_s, stretch.end_s);
        Ok(SoundPicture {
            picture_sha256: self.capture(raw, "image/png", name, "sound_picture", about).await?,
            media_sha256: self.media_sha256.clone(),
            start_s: stretch.start_s,
            end_s: stretch.end_s,
            max_hz,
            loudest: parse::loudest(&levels, stretch.span_s()),
            silent_share: parse::silent_share(&levels),
            width,
            height,
        })
    }
}

impl Bench<'_> {
    async fn clip(&self, stretch: Stretch, preroll_s: f64) -> Result<SoundClip, AdapterError> {
        self.ctx.progress(95.0, "Saving the sound").await?;
        let out = self.ctx.scratch_dir()?.join("clip.wav");
        let span = (stretch.start_s, stretch.span_s());
        let argv = parse::clip_argv(&self.ffmpeg, &self.media, span, preroll_s, &out.to_string_lossy());
        let run = self.tool(&argv).await?;
        if run.returncode != 0 {
            return Err(AdapterError::parse_error(format!("ffmpeg failed: {}", complaint(&run))));
        }
        let raw = tokio::fs::read(&out).await.map_err(|err| broken("can't read the recording", err))?;
        let name =
            format!("sound_{}_{:.1}-{:.1}s.wav", &self.media_sha256[..12], stretch.start_s, stretch.end_s);
        let about = json!({"start_s": stretch.start_s, "end_s": stretch.end_s});
        Ok(SoundClip {
            clip_sha256: self.capture(raw, "audio/wav", name, "sound_clip", about).await?,
            media_sha256: self.media_sha256.clone(),
            start_s: stretch.start_s,
            end_s: stretch.end_s,
        })
    }
}

/// The adapter. ffmpeg's version is asked once per adapter.
#[derive(Debug, Clone, Default)]
pub struct MediaWatch {
    version: Arc<OnceCell<String>>,
}

impl MediaWatch {
    async fn tool_version(&self, ctx: &dyn RunContext) -> Result<String, AdapterError> {
        self.version
            .get_or_try_init(|| async {
                let env = tool_env(ctx.egress(), &ctx.scratch_dir()?.to_string_lossy(), &BTreeMap::new());
                let argv = [setting(ctx, "ffmpeg_bin")?.to_owned(), "-version".to_owned()];
                let line = tool_kit::tool_version(&argv, &env, VERSION_TIMEOUT).await?;
                Ok(line.split_whitespace().nth(2).map_or(line.clone(), |version| format!("ffmpeg {version}")))
            })
            .await
            .cloned()
    }
}

#[async_trait]
impl Adapter for MediaWatch {
    type Input = WatchInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: WatchInput) -> Result<RunSummary, AdapterError> {
        let max_sound_s = ctx
            .config()
            .get("max_sound_s")
            .and_then(|value| lax::float(value).ok())
            .filter(|s| (1.0..=7200.0).contains(s))
            .ok_or_else(|| AdapterError::not_configured("max_sound_s must be a number from 1 to 7200"))?;
        let short = &input.media_sha256[..12];
        let Some(source) = ctx.read_evidence(&input.media_sha256).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        let mime = &source.reference.mime;
        if !mime.starts_with("video/") && !mime.starts_with("audio/") {
            return Err(AdapterError::invalid_input(format!(
                "evidence {short}… is {mime}, not a video or recording"
            )));
        }
        ctx.rate().acquire().await?;
        let bench = Bench {
            ctx,
            options: ToolOptions {
                env: tool_env(ctx.egress(), &ctx.scratch_dir()?.to_string_lossy(), &BTreeMap::new()),
                cwd: None,
            },
            ffmpeg: setting(ctx, "ffmpeg_bin")?.to_owned(),
            ffprobe: setting(ctx, "ffprobe_bin")?.to_owned(),
            max_sound_s,
            version: self.tool_version(ctx).await?,
            media: source.path.to_string_lossy().into_owned(),
            media_sha256: input.media_sha256.clone(),
        };
        let probe = bench.probe().await?;
        let stretch = Stretch::of(&input, probe.duration_s)?;

        let mut made = Vec::new();
        let mut missing = Vec::new();
        if input.frames > 0 {
            let sheet =
                if probe.video { bench.frames(stretch, input.frames, probe.preroll_s).await? } else { None };
            match sheet {
                Some(sheet) => {
                    emit_result(ctx, &sheet).await?;
                    let n = sheet.times_s.len();
                    made.push(if n == 1 { "1 frame".to_owned() } else { format!("{n} frames") });
                }
                None if probe.video => missing.push("no frames in this stretch".to_owned()),
                None => missing.push("the file has no video".to_owned()),
            }
        }
        if input.sound || input.clip {
            if !probe.audio {
                missing.push("the file has no sound".to_owned());
            } else if stretch.span_s() > bench.max_sound_s {
                missing.push(format!(
                    "the sound is taken for at most {:.0} minutes at a time",
                    bench.max_sound_s / 60.0
                ));
            } else if stretch.span_s() < MIN_SOUND_S {
                missing.push("the stretch is too short for its sound".to_owned());
            } else {
                if input.sound {
                    emit_result(ctx, &bench.sound(stretch, probe.preroll_s).await?).await?;
                    made.push("the sound".to_owned());
                }
                if input.clip {
                    emit_result(ctx, &bench.clip(stretch, probe.preroll_s).await?).await?;
                    made.push("a recording".to_owned());
                }
            }
        }
        if made.is_empty() {
            return Err(AdapterError::invalid_input(missing.join("; ")));
        }
        ctx.progress(100.0, "Done").await?;
        let count = made.len() as i64;
        let mut message = format!(
            "{} from {} to {}",
            made.join(" and "),
            parse::clock(stretch.start_s),
            parse::clock(stretch.end_s)
        );
        if !missing.is_empty() {
            message.push_str(&format!(" ({})", missing.join("; ")));
        }
        Ok(RunSummary { message, results: count, evidence: count, tool_version: Some(bench.version) })
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        match self.tool_version(ctx).await {
            Ok(version) => Health { ok: true, detail: Some(version) },
            Err(err) => Health { ok: false, detail: Some(err.message) },
        }
    }
}
