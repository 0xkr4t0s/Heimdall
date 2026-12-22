//! `new_video` (MV-001/002/007/008/017, GEO-010): what to do with a video that has just turned up.
//! Save it, read its metadata and cut it into frames; pick frames (the operator, or evenly spread
//! ones when nobody is there to ask); search them on every engine; open a geolocation
//! investigation on the first one when asked to. An image goes through the same chain as its own
//! only frame.

use heimdall_adapter_sdk::InputError;
use heimdall_jobs::recipe::{Choice, Question};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::recipe::{Plan, Recipe, Seen, Want, in_range, read, unique};

pub const INGEST: &str = "media_ingest";
pub const KEYFRAMES: &str = "media_keyframes";
pub const METADATA: &str = "media_metadata";
pub const CREDENTIALS: &str = "media_c2pa";
/// Every reverse image search engine.
pub const ENGINES: &str = "revimg_*";

/// Frames one search takes at most (the job's own limit on runs can lower it).
const MAX_FRAMES: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Frames {
    /// Wait for the operator.
    Pick,
    /// Take `auto_frames` spread evenly over the video.
    Auto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    evidence_sha256: Option<String>,
    #[serde(default = "pick")]
    frames: Frames,
    #[serde(default = "auto_frames")]
    auto_frames: u32,
    /// Engines to search on, by adapter name; none given: every one that is on.
    #[serde(default)]
    engines: Option<Vec<String>>,
    #[serde(default)]
    geolocate: bool,
}

fn pick() -> Frames {
    Frames::Pick
}

fn auto_frames() -> u32 {
    4
}

pub struct NewVideo;

impl Recipe for NewVideo {
    fn name(&self) -> &'static str {
        "new_video"
    }

    fn title(&self) -> &'static str {
        "New video"
    }

    fn summary(&self) -> &'static str {
        "Saves a video, reads its metadata, cuts it into frames for you to pick from, and searches the frames on every engine."
    }

    fn steps(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("save", "Save the video"),
            ("inspect", "Metadata and frames"),
            ("frames", "Pick frames"),
            ("search", "Search the frames"),
            ("geolocate", "Open a geolocation"),
        ]
    }

    fn tools(&self) -> &'static [&'static str] {
        &[INGEST, KEYFRAMES, METADATA, CREDENTIALS, ENGINES]
    }

    fn first_tools(&self) -> &'static [&'static str] {
        &[INGEST]
    }

    fn reads(&self) -> &'static [&'static str] {
        &["MediaItem", "Keyframe"]
    }

    fn starts_from(&self) -> &'static [(&'static str, &'static str)] {
        &[("Url", "url"), ("Video", "evidence_sha256")]
    }

    fn adjustable(&self) -> &'static [&'static str] {
        &["engines", "geolocate"]
    }

    /// Without them it sends the frames to every engine that is on.
    fn named_by_rules(&self) -> &'static [&'static str] {
        &["engines"]
    }

    fn input_schema(&self) -> Value {
        json!({
            "title": "New video",
            "type": "object",
            "properties": {
                "url": {
                    "title": "Address of the post or video", "default": null,
                    "anyOf": [{"type": "string", "format": "uri", "maxLength": 2083}, {"type": "null"}],
                },
                "evidence_sha256": {
                    "title": "Or a video of the case (SHA-256)", "default": null,
                    "anyOf": [{"type": "string", "pattern": "^[0-9a-f]{64}$"}, {"type": "null"}],
                },
                "frames": {
                    "type": "string", "title": "Frames to search", "enum": ["pick", "auto"], "default": "pick",
                    "description": "pick: wait for you to choose; auto: take some spread over the video",
                },
                "auto_frames": {
                    "type": "integer", "title": "Frames taken when auto",
                    "default": 4, "minimum": 1, "maximum": 12,
                },
                "engines": {
                    "title": "Search engines", "default": null,
                    "description": "Adapter names; empty: every engine that is on",
                    "anyOf": [{"type": "array", "items": {"type": "string"}, "maxItems": 20}, {"type": "null"}],
                },
                "geolocate": {
                    "type": "boolean", "title": "Open a geolocation on the first frame", "default": false,
                },
            },
        })
    }

    fn check(&self, input: &Map<String, Value>) -> Result<Map<String, Value>, Vec<InputError>> {
        let (mut typed, _) = read::<Input>(input)?;
        // A form sends an empty field as "".
        typed.url = typed.url.filter(|u| !u.trim().is_empty());
        typed.evidence_sha256 = typed.evidence_sha256.filter(|s| !s.is_empty());
        typed.engines = typed.engines.filter(|e| !e.is_empty());
        let mut errors = Vec::new();
        if typed.url.is_some() == typed.evidence_sha256.is_some() {
            errors.push(InputError::at("url", "give either the address of a video or a video of the case"));
        }
        in_range("auto_frames", typed.auto_frames, 1, 12, &mut errors);
        for (i, engine) in typed.engines.iter().flatten().enumerate() {
            if !engine.starts_with("revimg_") {
                errors.push(InputError::new(
                    vec!["engines".into(), i.into()],
                    format!("{engine} is not a reverse image search engine"),
                ));
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        match serde_json::to_value(&typed) {
            Ok(Value::Object(map)) => Ok(map),
            _ => Err(vec![InputError::new(Vec::new(), "the input can't be stored")]),
        }
    }

    fn plan(&self, step: &str, seen: &Seen<'_>) -> Plan {
        let Some(input) = seen.input_as::<Input>() else {
            return Plan::Skip("the recipe's input can't be read".to_owned());
        };
        let saved = seen.of_kind("MediaItem").last();
        let engines = engines(seen, &input);
        match step {
            "save" => {
                let about = match (&input.url, &input.evidence_sha256) {
                    (Some(url), _) => json!({"url": url}),
                    (_, sha) => json!({"evidence_sha256": sha}),
                };
                Plan::Run { wants: vec![Want::fields(INGEST, about)], note: None }
            }
            "inspect" => {
                let Some((sha, kind)) = saved.and_then(media) else {
                    return Plan::Skip("no media was saved".to_owned());
                };
                let of = json!({"media_sha256": sha});
                let mut wants = vec![Want::fields(METADATA, of.clone()), Want::fields(CREDENTIALS, of)];
                match kind {
                    "video" => wants.insert(0, Want::fields(KEYFRAMES, json!({"video_sha256": sha}))),
                    "image" => {}
                    _ => return Plan::Skip(format!("it is {kind}, so there is nothing to see")),
                }
                Plan::Run { wants, note: None }
            }
            "frames" => {
                if engines == 0 && !input.geolocate {
                    return Plan::Skip("no search engine is on, so there is nothing to pick for".to_owned());
                }
                if let Some((sha, "image")) = saved.and_then(media) {
                    return Plan::Choose(vec![sha.to_owned()]);
                }
                let frames = frames(seen);
                if frames.is_empty() {
                    return Plan::Skip("no frame was saved".to_owned());
                }
                let max = (seen.room / engines.max(1)).clamp(1, MAX_FRAMES);
                if input.frames == Frames::Auto {
                    let n = usize::try_from(input.auto_frames).unwrap_or(1).min(max);
                    return Plan::Choose(spread(frames, n).into_iter().map(|f| f.value).collect());
                }
                Plan::Ask(Question {
                    step: step.to_owned(),
                    prompt: "Pick the frames to search.".to_owned(),
                    min: 1,
                    max,
                    options: frames,
                })
            }
            "search" => {
                let chosen = seen.chosen("frames");
                if chosen.is_empty() {
                    return Plan::Skip("no frame was picked".to_owned());
                }
                let wants = chosen
                    .iter()
                    .map(|sha| Want { only: input.engines.clone(), ..Want::pivot(ENGINES, "Image", sha) })
                    .collect();
                Plan::Run { wants, note: None }
            }
            "geolocate" if !input.geolocate => Plan::Skip("not asked for".to_owned()),
            "geolocate" => match seen.chosen("frames").first() {
                Some(sha) => Plan::Investigate(sha.clone()),
                None => Plan::Skip("no frame was picked".to_owned()),
            },
            other => Plan::Skip(format!("there is no step {other}")),
        }
    }
}

/// The saved media's hash and kind (`video`, `image` or `audio`).
fn media(item: &Value) -> Option<(&str, &str)> {
    Some((item["media_sha256"].as_str()?, item["kind"].as_str()?))
}

/// How many engines a frame would be searched on.
fn engines(seen: &Seen<'_>, input: &Input) -> usize {
    seen.tools_of(ENGINES)
        .filter(|name| input.engines.as_ref().is_none_or(|only| only.iter().any(|e| e == name)))
        .count()
}

/// The saved keyframes in video order.
fn frames(seen: &Seen<'_>) -> Vec<Choice> {
    let mut found: Vec<(f64, String)> = seen
        .of_kind("Keyframe")
        .filter_map(|k| Some((k["timestamp_s"].as_f64().unwrap_or(0.0), k["sha256"].as_str()?.to_owned())))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let at = |sha: &str| found.iter().find(|(_, s)| s == sha).map_or(0.0, |(t, _)| *t);
    unique(found.iter().map(|(_, sha)| sha.clone()))
        .into_iter()
        .map(|sha| Choice { label: timecode(at(&sha)), value: sha })
        .collect()
}

/// "1:05.2" for a position in the video.
fn timecode(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0).round();
    let minutes = (tenths / 600.0).floor();
    format!("{minutes:.0}:{:04.1}", (tenths - minutes * 600.0) / 10.0)
}

/// `n` of the items, the middle of each of `n` equal parts, so neither a black first frame nor the
/// credits at the end are the pick.
fn spread(items: Vec<Choice>, n: usize) -> Vec<Choice> {
    let len = items.len();
    if len <= n {
        return items;
    }
    let picks: Vec<usize> = (0..n).map(|i| (2 * i + 1) * len / (2 * n)).collect();
    items.into_iter().enumerate().filter(|(i, _)| picks.contains(i)).map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timecodes_carry_over_the_minute() {
        assert_eq!(timecode(0.0), "0:00.0");
        assert_eq!(timecode(59.96), "1:00.0");
        assert_eq!(timecode(65.24), "1:05.2");
        assert_eq!(timecode(3600.0), "60:00.0");
    }

    #[test]
    fn a_spread_is_even_and_never_repeats() {
        let items = |n: usize| -> Vec<Choice> {
            (0..n).map(|i| Choice { value: i.to_string(), label: String::new() }).collect()
        };
        let picked = |n, k| spread(items(n), k).into_iter().map(|c| c.value).collect::<Vec<_>>();
        assert_eq!(picked(3, 4), ["0", "1", "2"]);
        assert_eq!(picked(12, 4), ["1", "4", "7", "10"]);
        assert_eq!(picked(9, 1), ["4"]);
        for n in 1..60 {
            for k in 1..13 {
                assert_eq!(picked(n, k).len(), n.min(k), "{n} {k}");
            }
        }
    }
}
