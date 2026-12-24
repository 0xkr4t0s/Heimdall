//! `media_watch` on real ffmpeg (CI installs it).
//!
//! `four_colours_with_tone.mp4` is made for this: 12 s at 320x180 and 10 fps, red, green, blue and
//! white for 3 s each, with one key frame only, silent but for a 1 kHz tone from 6 to 8 s.
//! `starts_at_five_seconds.ts` is the same with its clock starting at 5 s, as recordings of a broadcast do.
//! `broadcast_with_key_frames.ts` has the colours for 8 s each, a key frame every 2 s and sound throughout.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use heimdall_adapter_media_watch::{FrameSheet, SoundClip, SoundPicture, WatchInput, adapter};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, RunSummary};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const COLOURS: &str = "four_colours_with_tone.mp4";
const LATE: &str = "starts_at_five_seconds.ts";
const BROADCAST: &str = "broadcast_with_key_frames.ts";
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

struct Case {
    ctx: FakeContext,
    sha256: String,
    _scratch: tempfile::TempDir,
}

fn case(name: &str, mime: &str) -> Case {
    let scratch = tempfile::tempdir().unwrap();
    let ctx = FakeContext::new(&adapter()).with_scratch(scratch.path().join("scratch"));
    ctx.add_evidence(&fixture(name), mime, "upload").unwrap();
    let sha256 = heimdall_core::canonical::sha256_hex(std::fs::read(fixture(name)).unwrap());
    Case { ctx, sha256, _scratch: scratch }
}

impl Case {
    fn input(&self, start_s: f64, end_s: Option<f64>, frames: u32, sound: bool) -> WatchInput {
        WatchInput { start_s, end_s, frames, sound, ..WatchInput::whole(&self.sha256) }
    }

    async fn run(&self, input: WatchInput) -> RunSummary {
        adapter().run(&self.ctx, input).await.unwrap()
    }

    fn sheet(&self) -> FrameSheet {
        serde_json::from_value(self.ctx.results().remove(0)).unwrap()
    }

    fn sound(&self) -> SoundPicture {
        serde_json::from_value(self.ctx.results().pop().unwrap()).unwrap()
    }

    fn picture(&self, n: usize) -> image::RgbImage {
        let CaptureData::Bytes(raw) = self.ctx.captures().remove(n).data else { panic!("not bytes") };
        image::load_from_memory(&raw).unwrap().to_rgb8()
    }
}

fn near(pixel: &image::Rgb<u8>, colour: [u8; 3]) -> bool {
    pixel.0.iter().zip(colour).all(|(a, b)| a.abs_diff(b) < 30)
}

#[tokio::test]
async fn mv020_a_sheet_shows_the_stretch_in_order_with_true_times() {
    for (name, mime) in [(COLOURS, "video/mp4"), (LATE, "video/mp2t")] {
        let case = case(name, mime);
        let summary = case.run(case.input(1.0, Some(12.0), 4, false)).await;
        assert_eq!(summary.message, "4 frames from 0:01.00 to 0:12.00", "{name}");
        let sheet = case.sheet();
        // Every 2.75 s from 1 s on, each at the next frame of a video with ten a second.
        for (time, wanted) in sheet.times_s.iter().zip([1.0, 3.8, 6.5, 9.3]) {
            assert!((time - wanted).abs() < 0.06, "{name}: {:?}", sheet.times_s);
        }
        let picture = case.picture(0);
        assert_eq!((sheet.width, sheet.height), picture.dimensions());
        let (cell_width, cell_height) = (picture.width() / sheet.columns, picture.height() / sheet.rows);
        for (n, colour) in [RED, GREEN, BLUE, WHITE].into_iter().enumerate() {
            let (column, row) = (n as u32 % sheet.columns, n as u32 / sheet.columns);
            let middle =
                picture.get_pixel(column * cell_width + cell_width / 2, row * cell_height + cell_height / 2);
            assert!(near(middle, colour), "{name}: frame {n} is {middle:?}");
        }
    }
}

/// A jump into a broadcast stream lands somewhere near. The frame has to be the one its time says.
#[tokio::test]
async fn mv020_a_frame_far_into_a_broadcast_stream_is_the_one_its_time_says() {
    for (at_s, colour) in [(8.2, GREEN), (16.2, BLUE), (23.7, BLUE), (24.2, WHITE), (31.5, WHITE)] {
        let case = case(BROADCAST, "video/mp2t");
        case.run(case.input(at_s, None, 1, false)).await;
        let sheet = case.sheet();
        assert!((sheet.times_s[0] - at_s).abs() < 0.11, "{at_s}: {:?}", sheet.times_s);
        let picture = case.picture(0);
        let middle = picture.get_pixel(80, 45);
        assert!(near(middle, colour), "the frame at {at_s} is {middle:?}");
    }
}

#[tokio::test]
async fn mv020_one_frame_comes_whole_and_as_a_keyframe() {
    let case = case(COLOURS, "video/mp4");
    case.run(case.input(7.04, None, 1, false)).await;
    let sheet = case.sheet();
    assert_eq!(sheet.times_s, [7.1]);
    assert_eq!((sheet.width, sheet.height), (320, 180));
    assert!(near(case.picture(0).get_pixel(160, 90), BLUE));
    let capture = case.ctx.captures().remove(0);
    assert_eq!(capture.options.derived_from.as_deref(), Some(case.sha256.as_str()));
    let transform = Value::Object(capture.options.transform.unwrap());
    assert_eq!(transform["op"], "keyframe");
    assert_eq!(transform["timestamp_s"], 7.1);
}

#[tokio::test]
async fn mv020_the_sound_is_drawn_where_it_is_heard() {
    for (name, mime) in [(COLOURS, "video/mp4"), (LATE, "video/mp2t")] {
        let case = case(name, mime);
        case.run(case.input(4.0, Some(12.0), 0, true)).await;
        let sound = case.sound();
        assert_eq!((sound.start_s, sound.end_s, sound.max_hz), (4.0, 12.0, 8000));
        assert!(sound.loudest.iter().all(|l| (5.9..=8.1).contains(&l.time_s)), "{:?}", sound.loudest);
        assert!((0.7..=0.8).contains(&sound.silent_share), "{}", sound.silent_share);
        // The tone runs over the second quarter, an eighth of the way up. Above it is nothing.
        let picture = case.picture(0);
        let brightest = |from: u32, to: u32| {
            let mut best = (0, 0);
            for y in 10..430 {
                let sum =
                    (from..to).map(|x| picture.get_pixel(x, y).0.map(u64::from).iter().sum::<u64>()).sum();
                best = best.max((sum, y));
            }
            best
        };
        let (tone, y) = brightest(420, 740);
        assert!((365..=390).contains(&y), "the tone is drawn at {y}");
        assert!(tone > 3 * brightest(60, 380).0.max(1), "it is quiet before the tone");
        assert!(tone > 3 * brightest(800, 1400).0.max(1), "and after it");
        assert_eq!(case.ctx.captures()[0].options.transform.clone().unwrap()["op"], "sound_picture");
    }
}

/// What a model that hears is sent (AI-018): the stretch itself, the tone where the file has it.
#[tokio::test]
async fn ai018_the_sound_is_saved_as_a_recording() {
    for (name, mime) in [(COLOURS, "video/mp4"), (LATE, "video/mp2t")] {
        let case = case(name, mime);
        let input = WatchInput { clip: true, ..case.input(4.0, Some(12.0), 0, false) };
        assert_eq!(case.run(input).await.message, "a recording from 0:04.00 to 0:12.00", "{name}");
        let clip: SoundClip = serde_json::from_value(case.ctx.results().remove(0)).unwrap();
        assert_eq!((clip.start_s, clip.media_sha256.as_str()), (4.0, case.sha256.as_str()));
        let capture = case.ctx.captures().remove(0);
        assert_eq!(capture.options.mime.as_deref(), Some("audio/wav"));
        let CaptureData::Bytes(raw) = capture.data else { panic!("not bytes") };
        let sound = heimdall_core::sound::Sound::read("clip", &raw).unwrap();
        assert!((sound.seconds() - 8.0).abs() < 0.2, "{name}: {}", sound.seconds());
        // Silent at the start, and the tone from two seconds in.
        let loudest = |from: usize, to: usize| {
            let samples = &sound.data()[44 + from * 32_000..44 + to * 32_000];
            samples.chunks(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().unwrap()
        };
        assert!(loudest(0, 1) < 50 && loudest(2, 3) > 500, "{name}: {} {}", loudest(0, 1), loudest(2, 3));
    }
}

#[tokio::test]
async fn mv020_what_a_file_lacks_is_said() {
    let case = case(COLOURS, "video/mp4");
    // A stretch within one frame gives that frame once, on a sheet of one.
    let summary = case.run(case.input(5.0, Some(5.05), 8, true)).await;
    assert_eq!(summary.message, "1 frame from 0:05.00 to 0:05.05 (the stretch is too short for its sound)");
    let beyond = adapter().run(&case.ctx, case.input(60.0, None, 4, true)).await.unwrap_err();
    assert_eq!(beyond.class, ErrorClass::InvalidInput);
    assert!(beyond.message.contains("0:12"), "{}", beyond.message);

    let gone = WatchInput::whole("0".repeat(64));
    let gone = adapter().run(&case.ctx, gone).await.unwrap_err();
    assert_eq!(gone.message, "no evidence 000000000000… in this case");
}

#[tokio::test]
async fn mv020_a_file_that_is_no_media_is_refused() {
    let case = case("not_a_video.txt", "video/mp4");
    let err = adapter().run(&case.ctx, WatchInput::whole(&case.sha256)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.starts_with("ffprobe can't read this file"), "{}", err.message);
}

#[test]
fn inputs_are_checked() {
    let sha = "a".repeat(64);
    let read = |extra: Value| {
        let mut raw = json!({"media_sha256": sha});
        raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        WatchInput::validate(&raw)
    };
    assert_eq!(read(json!({})).unwrap(), WatchInput::whole(&sha));
    assert_eq!(read(json!({"start_s": "1.5", "end_s": 3})).unwrap().end_s, Some(3.0));
    for bad in [
        json!({"media_sha256": "A"}),
        json!({"start_s": -1}),
        json!({"start_s": 5, "end_s": 5}),
        json!({"frames": 37}),
        json!({"frames": -1}),
        json!({"frames": 0, "sound": false}),
        json!({"sound": "loud"}),
    ] {
        assert_eq!(read(bad.clone()).unwrap_err().len(), 1, "{bad}");
    }
}
