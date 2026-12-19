//! Pure parts of `media_keyframes` (04 §3 rule 2): ffmpeg's arguments, its frame log, its progress
//! lines and de-duplication. No I/O here. Port of `media_keyframes/parse.py`.

use std::sync::LazyLock;

use heimdall_adapter_sdk::{pyfloat, pystr};
use regex::Regex;
use serde::Serialize;

/// Python's `\s` (`str.isspace`) in a pattern.
const S: &str = pystr::SPACE_CLASS;

#[allow(clippy::unwrap_used)] // constant patterns
static FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^frame:{S}*(\d+){S}+pts:{S}*-?\d+{S}+pts_time:{S}*([-\d.]+)")).unwrap()
});
#[allow(clippy::unwrap_used)]
static SCORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^lavfi\.scene_score=([\d.]+)").unwrap());
#[allow(clippy::unwrap_used)]
static OUT_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^out_time_us=(\d+)").unwrap());

/// Why a frame was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    First,
    Scene,
    Interval,
}

impl Reason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Reason::First => "first",
            Reason::Scene => "scene",
            Reason::Interval => "interval",
        }
    }
}

/// One frame ffmpeg kept.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Selected {
    /// 1-based, matches the image file number (`frame_000001.jpg`).
    pub index: usize,
    pub timestamp_s: f64,
    pub scene_score: Option<f64>,
}

/// `select_expr`: keep the first frame, every scene cut, and a frame whenever `interval_s` passed
/// since the last kept one (MV-002). One decoding pass does both.
pub fn select_expr(interval_s: f64, scene_threshold: f64) -> String {
    format!(
        "eq(n\\,0)+gt(scene\\,{})+gte(t-prev_selected_t\\,{})",
        pyfloat::format_g(scene_threshold),
        pyfloat::format_g(interval_s)
    )
}

/// `extract_argv`: one ffmpeg pass that writes the kept frames and their log.
pub fn extract_argv(
    ffmpeg: &str,
    video: &str,
    out_dir: &str,
    log: &str,
    interval_s: f64,
    scene_threshold: f64,
    quality: i64,
) -> Vec<String> {
    [
        ffmpeg,
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        // hostile media can't make ffmpeg fetch anything (06 §8)
        "-protocol_whitelist",
        "file,pipe",
        "-i",
        video,
        "-vf",
        &format!("select='{}',metadata=print:file={log}", select_expr(interval_s, scene_threshold)),
        "-fps_mode",
        "passthrough",
        "-q:v",
        &quality.to_string(),
        "-progress",
        "pipe:1",
        &format!("{out_dir}/frame_%06d.jpg"),
    ]
    .map(str::to_owned)
    .to_vec()
}

/// `probe_argv`: ffprobe's first video stream and the duration, as JSON.
pub fn probe_argv(ffprobe: &str, video: &str) -> Vec<String> {
    [
        ffprobe,
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height,codec_name:format=duration",
        "-of",
        "json",
        video,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// `str.splitlines()`.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.char_indices().find(|(_, c)| {
            matches!(
                c,
                '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
        }) {
            None => {
                lines.push(rest);
                break;
            }
            Some((i, c)) => {
                lines.push(&rest[..i]);
                let mut next = i + c.len_utf8();
                if c == '\r' && rest[next..].starts_with('\n') {
                    next += 1;
                }
                rest = &rest[next..];
            }
        }
    }
    lines
}

/// `float(text)` for text of `-`, `.` and Unicode decimal digits (what the patterns capture), or
/// the `ValueError`'s text.
fn float_of(text: &str) -> Result<f64, String> {
    let ascii: Option<String> = text
        .chars()
        .map(|c| match c {
            '-' | '.' => Some(c),
            _ => pystr::digit_value(c).and_then(|d| char::from_digit(d, 10)),
        })
        .collect();
    ascii
        .and_then(|a| a.parse::<f64>().ok())
        .ok_or_else(|| format!("could not convert string to float: {}", pystr::repr(text)))
}

/// `parse_frame_log`: ffmpeg's `metadata=print` log, one `frame:… pts_time:…` line per kept frame,
/// then its tags. A timestamp or score Python's `float()` refuses is the `ValueError`'s text.
pub fn parse_frame_log(text: &str) -> Result<Vec<Selected>, String> {
    let mut frames: Vec<Selected> = Vec::new();
    for line in splitlines(text) {
        let line = pystr::strip(line);
        if let Some(m) = FRAME.captures(line) {
            let timestamp_s = float_of(&m[2])?;
            frames.push(Selected { index: frames.len() + 1, timestamp_s, scene_score: None });
        } else if let Some(m) = SCORE.captures(line)
            && let Some(last) = frames.last_mut()
        {
            last.scene_score = Some(float_of(&m[1])?);
        }
    }
    Ok(frames)
}

/// `reason`: the first frame, a scene cut, or an interval frame.
pub fn reason(frame: &Selected, scene_threshold: f64) -> Reason {
    if frame.index == 1 {
        return Reason::First;
    }
    if frame.scene_score.is_some_and(|s| s > scene_threshold) {
        return Reason::Scene;
    }
    Reason::Interval
}

/// `out_time_s`: seconds of video processed, from an ffmpeg `-progress` line (`int(us) / 1e6`,
/// correctly rounded as Python's int division is, up to `u64`).
pub fn out_time_s(line: &str) -> Option<f64> {
    let m = OUT_TIME.captures(line)?;
    let Some(us) = pystr::parse_digits(&m[1]) else {
        // Beyond u64: Python still reads it; this is only close.
        let ascii: String = m[1]
            .chars()
            .filter_map(|c| pystr::digit_value(c).and_then(|d| char::from_digit(d, 10)))
            .collect();
        return ascii.parse::<f64>().ok().map(|f| f / 1_000_000.0);
    };
    #[allow(clippy::cast_precision_loss)] // exact below 2^53; above it, quotient and rest are exact
    let seconds = if us < (1 << 53) {
        us as f64 / 1_000_000.0
    } else {
        (us / 1_000_000) as f64 + (us % 1_000_000) as f64 / 1_000_000.0
    };
    Some(seconds)
}

/// `keep_distinct`: indexes of the hashes to keep, each more than `max_distance` bits from every
/// kept one. The hashes are `phash`'s 16 hex digits.
pub fn keep_distinct(hashes: &[String], max_distance: i64) -> Vec<usize> {
    let mut kept: Vec<usize> = Vec::new();
    for (i, h) in hashes.iter().enumerate() {
        let far = kept.iter().all(|&k| {
            heimdall_imaging::distance(h, &hashes[k]).map_or(true, |d| i64::from(d) > max_distance)
        });
        if far {
            kept.push(i);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_is_pythons() {
        assert_eq!(splitlines("a\r\nb\rc\n\nd\u{2028}"), ["a", "b", "c", "", "d"]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn floats_read_unicode_digits() {
        assert_eq!(float_of("\u{661}\u{662}.5"), Ok(12.5));
        assert_eq!(float_of("1."), Ok(1.0));
        assert_eq!(float_of("1.2.3"), Err("could not convert string to float: '1.2.3'".to_owned()));
    }

    #[test]
    fn progress_lines() {
        assert_eq!(out_time_s("out_time_us=15000000"), Some(15.0));
        assert_eq!(out_time_s("frame=10"), None);
    }
}
