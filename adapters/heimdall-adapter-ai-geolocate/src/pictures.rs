//! The pictures a round shows, and their pixels.
//!
//! The model names pictures by label and measures in the pixels it sees, which are those of the
//! runner's re-encoded copy (`heimdall_imaging::prepare_image`: upright, and fitted to
//! the size the case's model takes, [`ImageLimits`]). Models copy a 64-digit hash badly and are poor at
//! fractions, so labels and pixels are what they get, and this module turns both back.

use std::collections::BTreeMap;

use heimdall_adapter_sdk::{AdapterError, RunContext};
use heimdall_geoint_types::ToolResult;
use heimdall_imaging::{ImageLimits, prepare_image};
use serde_json::Value;

use crate::video::{self, Frame};

/// The label of the investigation's own picture.
pub const SUBJECT: &str = "subject";

/// The label of an evidence item: `subject`, or `P-` and the start of its hash, so it stays the same
/// from round to round.
pub fn label(sha256: &str, subject: &str) -> String {
    if sha256 == subject { SUBJECT.to_owned() } else { format!("P-{}", sha256.get(..8).unwrap_or(sha256)) }
}

/// Label to hash, for the subject and everything the investigation's tools captured.
pub fn labels(subject: &str, results: &[ToolResult]) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = results
        .iter()
        .flat_map(|r| &r.evidence)
        .map(|e| (label(&e.sha256, subject), e.sha256.clone()))
        .collect();
    out.insert(SUBJECT.to_owned(), subject.to_owned());
    out
}

/// Where a crop was cut from the subject or from a frame of it, in that picture's own pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A picture the round shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub label: String,
    pub sha256: String,
    /// The evidence item's bytes; the runner re-encodes them.
    pub data: Vec<u8>,
    /// Width and height as the model sees it.
    pub shown: (u32, u32),
    /// Width and height of the evidence item, upright: the pixels `media_crop` counts in.
    pub full: (u32, u32),
    /// Set when it is a crop of the subject, or of a frame of a video.
    pub cut: Option<Cut>,
    /// The frame of the video it is, or was cut from.
    pub frame: Option<Frame>,
}

impl Picture {
    /// Reads a picture as the runner will: one it can't decode is refused here, before the call.
    pub fn read(
        label: String,
        sha256: String,
        data: Vec<u8>,
        cut: Option<Cut>,
        limits: ImageLimits,
    ) -> Result<Self, AdapterError> {
        let part = prepare_image(&data, &label, limits)?;
        let shown = (part.width(), part.height());
        Ok(Self { label, sha256, data, shown, full: part.source_size(), cut, frame: None })
    }

    /// A box in shown pixels as fractions of the picture. `None` unless it is a box: four finite
    /// numbers, left before right, top before bottom, some of it inside the picture.
    pub fn fractions(&self, shown: &[f64]) -> Option<[f64; 4]> {
        let [x0, y0, x1, y1] = *shown else { return None };
        let (w, h) = (f64::from(self.shown.0), f64::from(self.shown.1));
        let b = [x0 / w, y0 / h, x1 / w, y1 / h];
        if b.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let b = b.map(|v| v.clamp(0.0, 1.0));
        (b[0] < b[2] && b[1] < b[3]).then_some(b)
    }

    /// The same box on the subject, or on the frame of a video: the workspace draws clue boxes there.
    /// `None` for a picture that is neither one of them nor a crop of one.
    pub fn on_subject(&self, b: [f64; 4], subject_full: Option<(u32, u32)>) -> Option<[f64; 4]> {
        let Some(cut) = self.cut else {
            return (self.label == SUBJECT || self.frame.is_some()).then_some(b);
        };
        let full = self.frame.as_ref().map(|f| f.size).or(subject_full)?;
        let (w, h) = (f64::from(full.0), f64::from(full.1));
        let x = |v: f64| ((cut.x + v * cut.width) / w).clamp(0.0, 1.0);
        let y = |v: f64| ((cut.y + v * cut.height) / h).clamp(0.0, 1.0);
        let out = [x(b[0]), y(b[1]), x(b[2]), y(b[3])];
        (out[0] < out[2] && out[1] < out[3]).then_some(out)
    }

    /// A box `x, y, width, height` in shown pixels in the evidence item's pixels, cut to the picture.
    pub fn crop_box(&self, x: f64, y: f64, width: f64, height: f64) -> Option<[i64; 4]> {
        let b = self.fractions(&[x, y, x + width, y + height])?;
        let (w, h) = (f64::from(self.full.0), f64::from(self.full.1));
        #[allow(clippy::cast_possible_truncation)] // inside the picture
        let [x0, y0, x1, y1] = [b[0] * w, b[1] * h, b[2] * w, b[3] * h].map(|v| v.round() as i64);
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
    }
}

/// The crop that made `sha256` and what it was cut from, one of `sources`, from the results of
/// `media_crop`.
fn cut_of<'a>(sha256: &str, sources: &[&'a str], results: &[ToolResult]) -> Option<(Cut, &'a str)> {
    results.iter().filter(|r| r.tool == "media_crop").flat_map(|r| &r.results).find_map(|r| {
        let p = r.get("payload")?;
        let is = |key: &str, sha: &str| p.get(key).and_then(Value::as_str) == Some(sha);
        let n = |key: &str| p.get(key).and_then(Value::as_f64);
        let source = sources.iter().find(|s| is("sha256", sha256) && is("source_sha256", s))?;
        Some((Cut { x: n("x")?, y: n("y")?, width: n("width")?, height: n("height")? }, *source))
    })
}

pub(crate) async fn load(
    ctx: &dyn RunContext,
    sha256: &str,
    subject: &str,
    results: &[ToolResult],
    limits: ImageLimits,
) -> Result<Picture, AdapterError> {
    let label = label(sha256, subject);
    let Some(file) = ctx.read_evidence(sha256).await? else {
        return Err(AdapterError::invalid_input(format!("no evidence {label} in this case")));
    };
    let mime = file.reference.mime.as_str();
    if !mime.starts_with("image/") {
        return Err(AdapterError::invalid_input(format!("{label} is {mime}, not a picture")));
    }
    let data = tokio::fs::read(&file.path)
        .await
        .map_err(|e| AdapterError::parse_error(format!("{label} could not be read: {e}")))?;
    let frames = video::frames(results, subject);
    let sources: Vec<&str> =
        std::iter::once(subject).chain(frames.iter().map(|f| f.sha256.as_str())).collect();
    let (cut, source) = cut_of(sha256, &sources, results).unzip();
    let frame = frames.iter().find(|f| f.sha256 == source.unwrap_or(sha256)).cloned();
    let sha256 = sha256.to_owned();
    let picture = tokio::task::spawn_blocking(move || Picture::read(label, sha256, data, cut, limits))
        .await
        .map_err(|e| AdapterError::parse_error(format!("a picture could not be read: {e}")))??;
    Ok(Picture { frame, ..picture })
}

/// The pictures `results` captured, newest first.
pub(crate) fn newest(results: &[ToolResult]) -> Vec<&str> {
    let all = results.iter().rev().flat_map(|r| r.evidence.iter().rev());
    all.filter(|e| e.mime.starts_with("image/")).map(|e| e.sha256.as_str()).collect()
}

/// The subject, then the newest pictures `fresh` tool results captured, at most `max` in all.
pub async fn gather(
    ctx: &dyn RunContext,
    subject: &str,
    fresh: &[ToolResult],
    max: usize,
) -> Result<Vec<Picture>, AdapterError> {
    load_all(ctx, subject, newest(fresh).into_iter(), subject, fresh, max).await
}

/// `first`, then those of `wanted` in their order, each once, at most `max` in all. A picture that
/// can't be shown is left out with a log line; `first` has to be there.
pub(crate) async fn load_all(
    ctx: &dyn RunContext,
    first: &str,
    wanted: impl Iterator<Item = &str>,
    subject: &str,
    results: &[ToolResult],
    max: usize,
) -> Result<Vec<Picture>, AdapterError> {
    let limits = ctx.llm()?.image_limits().await?;
    let mut out = vec![load(ctx, first, subject, results, limits).await?];
    let mut seen = vec![first];
    for sha in wanted {
        if out.len() >= max.max(1) {
            break;
        }
        if seen.contains(&sha) {
            continue;
        }
        seen.push(sha);
        match load(ctx, sha, subject, results, limits).await {
            Ok(picture) => out.push(picture),
            Err(e) => ctx.log().warning(
                "geolocate.picture_skipped",
                &[("picture", Value::from(label(sha, subject))), ("error", Value::from(e.message.clone()))],
            ),
        }
    }
    Ok(out)
}
