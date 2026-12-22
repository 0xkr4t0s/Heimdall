//! The pictures a round shows, and their pixels.
//!
//! The model names pictures by label and measures in the pixels it sees, which are those of the
//! runner's re-encoded copy (`heimdall_imaging::prepare_image`: upright, at most
//! [`DEFAULT_MAX_EDGE`] on the long side). Models copy a 64-digit hash badly and are poor at
//! fractions, so labels and pixels are what they get, and this module turns both back.

use std::collections::BTreeMap;
use std::io::Cursor;

use heimdall_adapter_sdk::{AdapterError, RunContext};
use heimdall_geoint_types::ToolResult;
use heimdall_imaging::prepare_image;
use heimdall_imaging::vision::{DEFAULT_MAX_EDGE, thumbnail_size};
use serde_json::Value;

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

/// Where a crop was cut from the subject, in the subject's own pixels.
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
    /// Set when it is a crop of the subject.
    pub cut: Option<Cut>,
}

fn full_size(raw: &[u8], shown: (u32, u32)) -> Option<(u32, u32)> {
    let (w, h) =
        image::ImageReader::new(Cursor::new(raw)).with_guessed_format().ok()?.into_dimensions().ok()?;
    // The header's size is before the orientation is applied: take the way round that gives `shown`.
    let fits = |w, h| thumbnail_size(w, h, DEFAULT_MAX_EDGE).unwrap_or((w, h)) == shown;
    if !fits(w, h) && fits(h, w) { Some((h, w)) } else { Some((w, h)) }
}

impl Picture {
    /// Reads a picture as the runner will: one it can't decode is refused here, before the call.
    pub fn read(
        label: String,
        sha256: String,
        data: Vec<u8>,
        cut: Option<Cut>,
    ) -> Result<Self, AdapterError> {
        let part = prepare_image(&data, &label, DEFAULT_MAX_EDGE)?;
        let shown = (part.width(), part.height());
        let full = full_size(&data, shown).unwrap_or(shown);
        Ok(Self { label, sha256, data, shown, full, cut })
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

    /// The same box on the subject: the workspace draws clue boxes there. `None` for a picture that
    /// isn't the subject or a crop of it.
    pub fn on_subject(&self, b: [f64; 4], subject_full: (u32, u32)) -> Option<[f64; 4]> {
        if self.label == SUBJECT {
            return Some(b);
        }
        let cut = self.cut?;
        let (w, h) = (f64::from(subject_full.0), f64::from(subject_full.1));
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

/// The crop of the subject that made `sha256`, from the results of `media_crop`.
fn cut_of(sha256: &str, subject: &str, results: &[ToolResult]) -> Option<Cut> {
    results.iter().filter(|r| r.tool == "media_crop").flat_map(|r| &r.results).find_map(|r| {
        let p = r.get("payload")?;
        let is = |key: &str, sha: &str| p.get(key).and_then(Value::as_str) == Some(sha);
        let n = |key: &str| p.get(key).and_then(Value::as_f64);
        (is("sha256", sha256) && is("source_sha256", subject)).then_some(())?;
        Some(Cut { x: n("x")?, y: n("y")?, width: n("width")?, height: n("height")? })
    })
}

async fn load(
    ctx: &dyn RunContext,
    sha256: &str,
    subject: &str,
    results: &[ToolResult],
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
    let cut = cut_of(sha256, subject, results);
    let sha256 = sha256.to_owned();
    tokio::task::spawn_blocking(move || Picture::read(label, sha256, data, cut))
        .await
        .map_err(|e| AdapterError::parse_error(format!("a picture could not be read: {e}")))?
}

/// The subject, then the newest pictures `fresh` tool results captured, at most `max` in all. A tool's
/// picture that can't be shown is left out with a log line; the subject has to be there.
pub async fn gather(
    ctx: &dyn RunContext,
    subject: &str,
    fresh: &[ToolResult],
    max: usize,
) -> Result<Vec<Picture>, AdapterError> {
    let mut out = vec![load(ctx, subject, subject, fresh).await?];
    let mut wanted: Vec<&str> = Vec::new();
    for evidence in fresh.iter().rev().flat_map(|r| r.evidence.iter().rev()) {
        let sha = evidence.sha256.as_str();
        if evidence.mime.starts_with("image/") && sha != subject && !wanted.contains(&sha) {
            wanted.push(sha);
        }
    }
    for sha in wanted {
        if out.len() >= max.max(1) {
            break;
        }
        match load(ctx, sha, subject, fresh).await {
            Ok(picture) => out.push(picture),
            Err(e) => ctx.log().warning(
                "geolocate.picture_skipped",
                &[("picture", Value::from(label(sha, subject))), ("error", Value::from(e.message.clone()))],
            ),
        }
    }
    Ok(out)
}
