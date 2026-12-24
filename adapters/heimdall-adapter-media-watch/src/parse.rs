//! Pure parts of `media_watch` (04 §3 rule 2): the tools' arguments, what they print, which moments of
//! a stretch are looked at, and what its sound levels say. No I/O here.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The sample rate the sound is drawn at. Its picture reaches half of this, 8 kHz.
pub const SAMPLE_RATE: u32 = 16_000;
/// Quieter than this counts as silence.
pub const SILENCE_DBFS: f64 = -60.0;
/// The most moments named as the loudest.
const LOUDEST: usize = 5;

/// What the file holds, as ffprobe tells it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Probe {
    /// Moving pictures; the cover of a song isn't.
    pub video: bool,
    pub audio: bool,
    pub duration_s: Option<f64>,
    /// How long before a moment reading has to start. A broadcast stream (MPEG-TS, MPEG-PS) has no index,
    /// so a jump lands somewhere near and what lies before the next key frame is lost.
    pub preroll_s: f64,
}

/// Longer than broadcasts go between key frames.
const PREROLL_S: f64 = 15.0;

/// A place to start reading and how much to pass over from there.
fn approach(at_s: f64, preroll_s: f64) -> (f64, f64) {
    let from = (at_s - preroll_s).max(0.0);
    (from, at_s - from)
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|&arg| arg.to_owned()).collect()
}

pub fn probe_argv(ffprobe: &str, media: &str) -> Vec<String> {
    owned(&[
        ffprobe,
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-show_entries",
        "stream=codec_type:stream_disposition=attached_pic:format=duration,format_name",
        "-of",
        "json=compact=1",
        media,
    ])
}

/// ffprobe's answer, `None` when it isn't one.
pub fn read_probe(text: &str) -> Option<Probe> {
    let answer: Value = serde_json::from_str(text).ok()?;
    let streams = answer.get("streams")?.as_array()?;
    let has = |kind: &str| {
        streams
            .iter()
            .any(|s| s["codec_type"] == kind && s["disposition"]["attached_pic"].as_i64() != Some(1))
    };
    let duration_s = answer["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
    Some(Probe {
        video: has("video"),
        audio: has("audio"),
        duration_s: duration_s.filter(|d| d.is_finite() && *d > 0.0),
        preroll_s: match answer["format"]["format_name"].as_str() {
            Some(name) if name.starts_with("mpeg") => PREROLL_S,
            _ => 0.0,
        },
    })
}

/// `frames` moments spread evenly over the stretch, the first at its start.
pub fn moments(start_s: f64, end_s: f64, frames: u32) -> Vec<f64> {
    let step = (end_s - start_s) / f64::from(frames.max(1));
    (0..frames).map(|n| start_s + step * f64::from(n)).collect()
}

/// Reads the first frame at or after `at_s`, no wider than `max_width`. `showinfo` prints its time to
/// stderr. That is the file's own clock counted from its start (`-copyts -start_at_zero`): ffmpeg 6 can
/// count seconds wrong from where a jump in a broadcast stream with sound landed.
pub fn frame_argv(
    ffmpeg: &str,
    video: &str,
    at_s: f64,
    preroll_s: f64,
    max_width: Option<u32>,
    out: &str,
) -> Vec<String> {
    let (from, skip) = approach(at_s, preroll_s);
    let mut filters = String::new();
    if skip > 0.0 {
        filters.push_str(&format!("select=gte(t\\,{at_s:.6}),"));
    }
    filters.push_str("showinfo=checksum=0");
    if let Some(width) = max_width {
        filters.push_str(&format!(",scale=w=min(iw\\,{width}):h=-2"));
    }
    owned(&[
        ffmpeg,
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-v",
        "info",
        // hostile media can't make ffmpeg fetch anything (06 §8)
        "-protocol_whitelist",
        "file,pipe",
        "-copyts",
        "-start_at_zero",
        "-ss",
        &format!("{from:.6}"),
        "-i",
        video,
        // the first real video stream, not a cover picture
        "-map",
        "0:V:0",
        "-vf",
        &filters,
        "-frames:v",
        "1",
        "-q:v",
        "2",
        "-y",
        out,
    ])
}

/// The time of the first frame `showinfo` saw.
pub fn frame_time(stderr: &str) -> Option<f64> {
    let line = stderr.lines().find(|l| l.contains("showinfo") && l.contains(" pts_time:"))?;
    let time = line.split(" pts_time:").nth(1)?.split_whitespace().next()?;
    time.parse::<f64>().ok().filter(|t| t.is_finite())
}

/// How much sound one level covers: enough detail for the stretch, at most some 600 levels.
pub fn level_window(span_s: f64) -> f64 {
    (span_s / 600.0).max(0.1)
}

/// Draws the sound of a stretch as a spectrogram without axes, and logs its level per window. Sound that
/// starts late or ends early is filled up with silence, so the picture always spans the stretch.
pub fn sound_argv(
    ffmpeg: &str,
    media: &str,
    (start_s, span_s): (f64, f64),
    preroll_s: f64,
    (width, height): (u32, u32),
    log: &str,
    out: &str,
) -> Vec<String> {
    let (from, skip) = approach(start_s, preroll_s);
    let until = skip + span_s;
    let samples = (level_window(span_s) * f64::from(SAMPLE_RATE)).round();
    let filters = format!(
        "[0:a:0]aresample={SAMPLE_RATE}:async=1:first_pts=0,aformat=channel_layouts=mono,\
         apad=whole_dur={until:.6},atrim=start={skip:.6}:end={until:.6},asetpts=PTS-STARTPTS,asetnsamples=n={samples}:p=0,\
         astats=metadata=1:reset=1,\
         ametadata=print:key=lavfi.astats.Overall.RMS_level:file={log},\
         showspectrumpic=s={width}x{height}:legend=0:scale=log:color=magma[picture]"
    );
    owned(&[
        ffmpeg,
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-ss",
        &format!("{from:.6}"),
        "-t",
        &format!("{until:.6}"),
        "-i",
        media,
        "-filter_complex",
        &filters,
        "-map",
        "[picture]",
        "-frames:v",
        "1",
        "-y",
        out,
    ])
}

/// Saves the sound of a stretch for a model that hears (AI-018): one channel, 16 kHz, 16 bits, and nothing
/// of what else the file says about itself. Silence fills what the sound lacks, so a moment of the
/// recording is `start_s` and that moment in the file.
pub fn clip_argv(
    ffmpeg: &str,
    media: &str,
    (start_s, span_s): (f64, f64),
    preroll_s: f64,
    out: &str,
) -> Vec<String> {
    let (from, skip) = approach(start_s, preroll_s);
    let until = skip + span_s;
    let filters = format!(
        "aresample={SAMPLE_RATE}:async=1:first_pts=0,aformat=channel_layouts=mono,\
         apad=whole_dur={until:.6},atrim=start={skip:.6}:end={until:.6},asetpts=PTS-STARTPTS"
    );
    owned(&[
        ffmpeg,
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-ss",
        &format!("{from:.6}"),
        "-t",
        &format!("{until:.6}"),
        "-i",
        media,
        "-map",
        "0:a:0",
        "-af",
        &filters,
        "-map_metadata",
        "-1",
        "-fflags",
        "+bitexact",
        "-c:a",
        "pcm_s16le",
        "-f",
        "wav",
        "-y",
        out,
    ])
}

/// A moment of the sound and how loud it is, in dB below the loudest a file can hold.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Level {
    /// Counted from the start of the file.
    pub time_s: f64,
    pub dbfs: f64,
}

/// The levels `ametadata` logged. Full silence (`-inf`) is -120.
pub fn read_levels(log: &str, start_s: f64) -> Vec<Level> {
    let mut levels = Vec::new();
    let mut time = None;
    for line in log.lines() {
        if let Some((_, rest)) = line.split_once("pts_time:") {
            time = rest.split_whitespace().next().and_then(|t| t.parse::<f64>().ok());
        } else if let (Some(at), Some(value)) = (time, line.strip_prefix("lavfi.astats.Overall.RMS_level=")) {
            let dbfs = value.trim().parse::<f64>().unwrap_or(f64::NEG_INFINITY).max(-120.0);
            levels.push(Level { time_s: round(start_s + at, 100.0), dbfs: round(dbfs, 10.0) });
            time = None;
        }
    }
    levels
}

/// The loudest moments in the order they come, no two within a twentieth of the stretch (or a second).
pub fn loudest(levels: &[Level], span_s: f64) -> Vec<Level> {
    let apart = (span_s / 20.0).max(1.0);
    let mut by_level: Vec<Level> = levels.iter().copied().filter(|l| l.dbfs > SILENCE_DBFS).collect();
    by_level.sort_by(|a, b| b.dbfs.total_cmp(&a.dbfs));
    let mut picked: Vec<Level> = Vec::new();
    for level in by_level {
        if picked.len() < LOUDEST && picked.iter().all(|p| (p.time_s - level.time_s).abs() >= apart) {
            picked.push(level);
        }
    }
    picked.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
    picked
}

/// The share of the stretch that is silent, 0 to 1.
pub fn silent_share(levels: &[Level]) -> f64 {
    let silent = levels.iter().filter(|l| l.dbfs <= SILENCE_DBFS).count();
    round(silent as f64 / levels.len().max(1) as f64, 100.0)
}

/// `value` to the nearest `1 / parts`.
pub fn round(value: f64, parts: f64) -> f64 {
    (value * parts).round() / parts
}

/// `1:05.30`, or `1:02:05.30` from an hour on.
pub fn clock(time_s: f64) -> String {
    let hundredths = (time_s.max(0.0) * 100.0).round() as u64;
    let (seconds, rest) = (hundredths / 100, hundredths % 100);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{rest:02}")
    } else {
        format!("{minutes}:{seconds:02}.{rest:02}")
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_cover_picture_is_no_video() {
        let song = r#"{"streams":[{"codec_type":"audio","disposition":{"attached_pic":0}},
            {"codec_type":"video","disposition":{"attached_pic":1}}],"format":{"duration":"3.5"}}"#;
        assert_eq!(
            read_probe(song),
            Some(Probe { video: false, audio: true, duration_s: Some(3.5), preroll_s: 0.0 })
        );
        let live =
            r#"{"streams":[{"codec_type":"video"}],"format":{"duration":"N/A","format_name":"mpegts"}}"#;
        assert_eq!(
            read_probe(live),
            Some(Probe { video: true, audio: false, duration_s: None, preroll_s: 15.0 })
        );
        assert_eq!(read_probe("{}"), None);
        assert_eq!(read_probe("no"), None);
    }

    #[test]
    fn moments_start_at_the_start_and_stop_before_the_end() {
        assert_eq!(moments(10.0, 20.0, 4), [10.0, 12.5, 15.0, 17.5]);
        assert_eq!(moments(3.0, 9.0, 1), [3.0]);
        assert!(moments(3.0, 9.0, 0).is_empty());
    }

    #[test]
    fn a_frame_s_time_is_read_from_showinfo() {
        let stderr = "Stream #0:0 pts_time: none\n\
            [Parsed_showinfo_0 @ 0x55] config in time_base: 1/10240\n\
            [Parsed_showinfo_0 @ 0x55] n:   0 pts:    512 pts_time:0.05    duration: 1024\n";
        assert_eq!(frame_time(stderr), Some(0.05));
        assert_eq!(frame_time("nothing"), None);
    }

    #[test]
    fn levels_are_read_and_summed_up() {
        let log = "frame:0    pts:0       pts_time:0\nlavfi.astats.Overall.RMS_level=-20.04\n\
            frame:1    pts:1600    pts_time:0.1\nlavfi.astats.Overall.RMS_level=-inf\n\
            frame:2    pts:32000   pts_time:2\nlavfi.astats.Overall.RMS_level=-10.5\n\
            frame:3    pts:33600   pts_time:2.1\nlavfi.astats.Overall.RMS_level=-10.6\n";
        let levels = read_levels(log, 5.0);
        let level = |time_s, dbfs| Level { time_s, dbfs };
        assert_eq!(levels, [level(5.0, -20.0), level(5.1, -120.0), level(7.0, -10.5), level(7.1, -10.6)]);
        assert_eq!(loudest(&levels, 3.0), [level(5.0, -20.0), level(7.0, -10.5)]);
        assert_eq!(silent_share(&levels), 0.25);
        assert_eq!(silent_share(&[]), 0.0);
    }

    #[test]
    fn times_read_as_a_player_shows_them() {
        assert_eq!(clock(0.0), "0:00.00");
        assert_eq!(clock(65.299), "1:05.30");
        assert_eq!(clock(59.999), "1:00.00");
        assert_eq!(clock(3725.3), "1:02:05.30");
    }
}
