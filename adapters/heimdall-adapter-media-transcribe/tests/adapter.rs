//! The reference's tests (`backend/heimdall/adapters/media_transcribe/test_adapter.py`) redone on
//! the Rust test kit (08 §3 Media): AI-005 on English speech from espeak-ng, the pure parts on
//! engine output, and the adapter with the real ffmpeg (CI installs it) and a stand-in engine. The
//! engine's own tests (unknown language, bad audio, `--version`) are `heimdall-transcribe`'s, in
//! `tools/py/transcribe/` (card R24).
//!
//! The tests with a real Whisper model need `HEIMDALL_TEST_WHISPER_MODEL` (a CTranslate2 model
//! directory) and `heimdall-transcribe` on `PATH` (or `HEIMDALL_TEST_TRANSCRIBE`); they pass
//! without running when either is missing.
//!
//! Fixtures (copies of the reference's, made 2026-10-10):
//! - `2026-10-10_harbour_speech.ogg`: `espeak-ng -v en-us -s 140` saying "The meeting is at the old
//!   harbour at nine o'clock tomorrow morning. Bring the documents and the blue car.", after 1 s of
//!   silence and followed by 1.5 s, Opus 24 kb/s mono (9.9 s).
//! - `2026-10-10_harbour_speech.mp4`: the same audio (AAC) under a plain 320x180 H.264 picture.
//! - `2026-10-10_harbour_speech.engine.jsonl`: engine output in the shape faster-whisper 1.2
//!   produces for it, written by hand (with a blank segment, which Whisper sometimes emits).
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use heimdall_adapter_media_transcribe::{
    EngineError, EngineOptions, Info, Line, LineError, Segment, Task, TranscribeInput, adapter, decode_argv,
    engine_argv, parse_line, parse_probe, text_of, timestamp, to_vtt,
};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass};
use serde_json::{Map, Value, json};

fn fixtures() -> PathBuf {
    PathBuf::from(format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")))
}

fn ogg() -> PathBuf {
    fixtures().join("2026-10-10_harbour_speech.ogg")
}

fn mp4() -> PathBuf {
    fixtures().join("2026-10-10_harbour_speech.mp4")
}

fn engine_out() -> String {
    std::fs::read_to_string(fixtures().join("2026-10-10_harbour_speech.engine.jsonl")).unwrap()
}

/// The keyframes adapter's scene-cut video, which has no audio track.
fn silent_video() -> PathBuf {
    PathBuf::from(format!(
        "{}/../heimdall-adapter-media-keyframes/tests/fixtures/2026-10-04_four_scenes.mp4",
        env!("CARGO_MANIFEST_DIR")
    ))
}

// ---- pure parts ----

fn parsed() -> Vec<Line> {
    engine_out().lines().map(|l| parse_line(l).unwrap()).filter(|l| *l != Line::Nothing).collect()
}

fn segments() -> Vec<Segment> {
    parsed()
        .into_iter()
        .filter_map(|l| match l {
            Line::Segment(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[test]
fn ai005_engine_lines_become_timed_segments() {
    let items = parsed();
    assert_eq!(
        items[0],
        Line::Info(Info { language: "en".into(), language_probability: 0.9871, duration_s: 9.879 })
    );
    let texts: Vec<String> = segments().into_iter().map(|s| s.text).collect();
    // The blank segment is dropped, text is trimmed.
    assert_eq!(
        texts,
        [
            "The meeting is at the old harbour at nine o'clock tomorrow morning.",
            "Bring the documents and the blue car."
        ]
    );
    let first = &segments()[0];
    assert_eq!((first.start_s, first.end_s), (1.0, 5.12));
    assert_eq!(parse_line("UserWarning: something from a library"), Ok(Line::Nothing));
    let e = parse_line(r#"{"type": "error", "kind": "language", "message": "Whisper has no language 'xx'"}"#);
    assert_eq!(
        e,
        Err(LineError::Engine(EngineError {
            kind: "language".into(),
            message: "Whisper has no language 'xx'".into()
        }))
    );
}

#[test]
fn transcript_as_webvtt_and_text() {
    let segments = segments();
    assert_eq!(
        to_vtt(&segments).unwrap(),
        "WEBVTT\n\n00:00:01.000 --> 00:00:05.120\n\
         The meeting is at the old harbour at nine o'clock tomorrow morning.\n\n\
         00:00:05.400 --> 00:00:08.380\nBring the documents and the blue car.\n"
    );
    assert_eq!(timestamp(3723.4567).unwrap(), "01:02:03.457");
    let tricky =
        Segment { start_s: 0.0, end_s: 1.0, text: "a --> b".into(), avg_logprob: 0.0, no_speech_prob: 0.0 };
    assert!(to_vtt(&[tricky]).unwrap().contains("a -> b")); // a cue's text may not contain the arrow
    assert_eq!(text_of(&segments).matches('\n').count(), 1);
}

#[test]
fn arguments_and_probe() {
    assert_eq!(
        decode_argv("ffmpeg", "/in.mp4", "/a.wav")[5..9],
        ["-protocol_whitelist", "file,pipe", "-i", "/in.mp4"]
    );
    let options = EngineOptions {
        language: None,
        task: "translate",
        compute_type: "int8",
        threads: 2,
        beam_size: 5,
        vad: true,
    };
    let argv = engine_argv("heimdall-transcribe", "/models/small", "/a.wav", &options);
    assert_eq!(argv[0], "heimdall-transcribe");
    assert_eq!(argv.last().unwrap(), "/a.wav");
    assert!(!argv.contains(&"--language".to_owned()));
    let task = argv.iter().position(|a| a == "--task").unwrap();
    assert_eq!(argv[task + 1], "translate");
    let with_lang = engine_argv(
        "e",
        "/m",
        "/a.wav",
        &EngineOptions { language: Some("ru"), task: "transcribe", vad: false, ..options },
    );
    assert_eq!(with_lang[with_lang.len() - 3..], ["--language", "ru", "/a.wav"]);
    assert!(with_lang.contains(&"off".to_owned()));
    let streams = r#"[{"index": 0, "codec_type": "video"}, {"index": 1, "codec_type": "audio"}]"#;
    let probe =
        parse_probe(&format!(r#"{{"streams": {streams}, "format": {{"duration": "9.879000"}}}}"#)).unwrap();
    assert!(probe.has_audio);
    assert_eq!(probe.duration_s, Some(9.879));
    assert!(!parse_probe(r#"{"streams": [{"codec_type": "video"}], "format": {}}"#).unwrap().has_audio);
}

// ---- the adapter with real ffmpeg and a stand-in engine ----

/// A model directory with a dummy model.bin, and an engine that keeps its arguments and its WAV
/// and replays the recorded output (or what `engine_out.jsonl` holds).
struct StandIn {
    dir: PathBuf,
    config: Map<String, Value>,
    engine: String,
}

impl StandIn {
    fn new(tmp: &Path) -> Self {
        let models = tmp.join("models");
        std::fs::create_dir_all(models.join("small")).unwrap();
        std::fs::write(models.join("small/model.bin"), b"weights").unwrap();
        std::fs::write(tmp.join("engine_out.jsonl"), engine_out()).unwrap();
        let script = tmp.join("engine.sh");
        let d = tmp.display();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = --version ]; then echo 'faster-whisper 1.2.1 (ctranslate2 4.8.2)'; exit 0; fi\n\
                 printf '%s\\n' \"$@\" > '{d}/argv.txt'\n\
                 for a in \"$@\"; do last=$a; done\n\
                 cp \"$last\" '{d}/audio.wav'\n\
                 cat '{d}/engine_out.jsonl'\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = adapter().meta().config.clone();
        config.insert("models_dir".into(), json!(models.to_string_lossy()));
        Self { dir: tmp.to_path_buf(), config, engine: script.to_string_lossy().into_owned() }
    }

    fn argv(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("argv.txt")).unwrap().lines().map(str::to_owned).collect()
    }

    fn context(&self, config: Map<String, Value>, path: &Path, mime: &str) -> (FakeContext, String) {
        let ctx = FakeContext::new(&adapter()).with_scratch(self.dir.join("scratch")).with_config(config);
        let sha = ctx.add_evidence(path, mime, "upload").unwrap().reference.sha256.to_string();
        (ctx, sha)
    }
}

fn after<'a>(argv: &'a [String], flag: &str) -> &'a str {
    &argv[argv.iter().position(|a| a == flag).unwrap() + 1]
}

#[tokio::test]
async fn ai005_evd008_video_speech_becomes_vtt_derived_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let stand_in = StandIn::new(tmp.path());
    let (ctx, sha) = stand_in.context(stand_in.config.clone(), &mp4(), "video/mp4");
    let summary =
        adapter().with_engine(&stand_in.engine).run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (1, 1));
    assert_eq!(summary.message, "2 segments of speech (en)");
    assert!(summary.tool_version.is_some());
    let result = &ctx.results()[0];
    assert_eq!(result["language"], "en");
    assert_eq!(result["language_probability"], json!(0.9871));
    assert_eq!(result["duration_s"], json!(9.879));
    assert!(result["text"].as_str().unwrap().starts_with("The meeting is at the old harbour"));
    assert_eq!(result["segments"].as_array().unwrap().len(), 2);
    let capture = ctx.captures().remove(0);
    assert_eq!(capture.options.derived_from.as_deref(), Some(sha.as_str()));
    assert_eq!(capture.options.mime.as_deref(), Some("text/vtt"));
    let transform = Value::Object(capture.options.transform.unwrap());
    assert_eq!(transform["op"], "transcribe");
    assert_eq!(transform["tool"], "faster-whisper");
    assert_eq!(transform["model"], "small");
    assert_eq!(transform["model_sha256"], heimdall_core::canonical::sha256_hex(b"weights"));
    assert_eq!(
        transform["params"],
        json!({"compute_type": "int8", "threads": 4, "beam_size": 5, "vad": true, "task": "transcribe", "language": null})
    );
    let vtt = ctx.blob(result["transcript_sha256"].as_str().unwrap()).unwrap();
    assert!(vtt.starts_with(b"WEBVTT\n\n00:00:01.000 --> 00:00:05.120\n"));
    let argv = stand_in.argv();
    assert_eq!(after(&argv, "--model"), format!("{}/small", stand_in.config["models_dir"].as_str().unwrap()));
    // The WAV ffmpeg made is what Whisper works on: mono, 16 kHz, 16-bit PCM.
    let wav = std::fs::read(tmp.path().join("audio.wav")).unwrap();
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1);
    assert_eq!(u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]), 16000);
    assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16);
}

#[tokio::test]
async fn language_and_translation_are_passed_through() {
    let tmp = tempfile::tempdir().unwrap();
    let stand_in = StandIn::new(tmp.path());
    let mut config = stand_in.config.clone();
    config.insert("vad".into(), json!("false")); // as it arrives from HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__VAD
    let (ctx, sha) = stand_in.context(config, &ogg(), "audio/ogg");
    let input =
        TranscribeInput { language: Some("en".into()), task: Task::Translate, ..TranscribeInput::new(&sha) };
    adapter().with_engine(&stand_in.engine).run(&ctx, input).await.unwrap();
    let argv = stand_in.argv();
    assert_eq!(after(&argv, "--language"), "en");
    assert_eq!(after(&argv, "--task"), "translate");
    assert_eq!(after(&argv, "--vad"), "off");
    let result = &ctx.results()[0];
    assert_eq!(result["task"], "translate");
    assert_eq!(result["language_probability"], Value::Null); // given, not detected
    assert!(ctx.captures()[0].options.original_name.as_deref().unwrap().ends_with(".en.vtt"));
}

#[tokio::test]
async fn video_without_audio_or_speech_gives_an_empty_result() {
    let tmp = tempfile::tempdir().unwrap();
    let stand_in = StandIn::new(tmp.path());
    let (ctx, sha) = stand_in.context(stand_in.config.clone(), &silent_video(), "video/mp4");
    let summary =
        adapter().with_engine(&stand_in.engine).run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    let result = &ctx.results()[0];
    assert_eq!(result["segments"], json!([]));
    assert_eq!(result["language"], Value::Null);
    assert_eq!(summary.message, "no audio track");
    assert!(ctx.captures().is_empty());

    std::fs::write(
        tmp.path().join("engine_out.jsonl"),
        "{\"type\": \"info\", \"language\": \"en\", \"language_probability\": 0.4, \"duration\": 9.9}\n",
    )
    .unwrap();
    let (ctx, sha) = stand_in.context(stand_in.config.clone(), &ogg(), "audio/ogg");
    let summary =
        adapter().with_engine(&stand_in.engine).run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    assert_eq!(summary.message, "no speech found");
    assert_eq!(summary.evidence, 0);
    assert!(ctx.captures().is_empty());
}

#[tokio::test]
async fn rejects_what_is_not_media_of_the_case_and_a_missing_model() {
    let tmp = tempfile::tempdir().unwrap();
    let stand_in = StandIn::new(tmp.path());
    let transcribe = adapter().with_engine(&stand_in.engine);
    let (ctx, sha) = stand_in.context(stand_in.config.clone(), &ogg(), "audio/ogg");
    let e = transcribe.run(&ctx, TranscribeInput::new(&"0".repeat(64))).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("no evidence"), "{e:?}");

    let note = tmp.path().join("note.txt");
    std::fs::write(&note, "not audio").unwrap();
    let item = ctx.add_evidence(&note, "text/plain", "upload").unwrap();
    let e = transcribe.run(&ctx, TranscribeInput::new(&item.reference.sha256.to_string())).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("not audio or video"), "{e:?}");

    let broken = tmp.path().join("broken.mp3");
    let mut bytes = b"ID3".to_vec();
    bytes.extend([0u8; 64]);
    std::fs::write(&broken, bytes).unwrap();
    let item = ctx.add_evidence(&broken, "audio/mpeg", "upload").unwrap();
    let e = transcribe.run(&ctx, TranscribeInput::new(&item.reference.sha256.to_string())).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("ffprobe can't read") || e.message.contains("can't decode"), "{e:?}");

    std::fs::write(
        tmp.path().join("engine_out.jsonl"),
        "{\"type\": \"error\", \"kind\": \"language\", \"message\": \"Whisper has no language 'zz'\"}\n",
    )
    .unwrap();
    let input = TranscribeInput { language: Some("zz".into()), ..TranscribeInput::new(&sha) };
    let e = transcribe.run(&ctx, input).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("no language 'zz'"), "{e:?}");

    let mut config = stand_in.config.clone();
    config.insert("model".into(), json!("large-v3"));
    let missing = FakeContext::new(&adapter()).with_scratch(tmp.path().join("s2")).with_config(config);
    let sha = missing.add_evidence(&ogg(), "audio/ogg", "upload").unwrap().reference.sha256.to_string();
    let e = transcribe.run(&missing, TranscribeInput::new(&sha)).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::SourceUnavailable);
    assert!(e.message.contains("no Whisper model"), "{e:?}");
    assert!(!transcribe.healthcheck(&missing).await.ok);
    let health = transcribe.healthcheck(&ctx).await;
    assert!(health.ok);
    assert_eq!(health.detail.as_deref(), Some("faster-whisper 1.2.1 (ctranslate2 4.8.2), model small"));
}

#[tokio::test]
async fn core005_cancelled_run_stops_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let stand_in = StandIn::new(tmp.path());
    let (ctx, sha) = stand_in.context(stand_in.config.clone(), &ogg(), "audio/ogg");
    ctx.cancelled.set();
    let summary =
        adapter().with_engine(&stand_in.engine).run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.captures().is_empty() && ctx.results().is_empty());
}

// ---- real Whisper ----

/// A real model and the transcription CLI, when both are there.
fn real_whisper() -> Option<(Map<String, Value>, String)> {
    let model = PathBuf::from(std::env::var("HEIMDALL_TEST_WHISPER_MODEL").ok()?);
    let engine =
        std::env::var("HEIMDALL_TEST_TRANSCRIBE").unwrap_or_else(|_| "heimdall-transcribe".to_owned());
    let mut config = adapter().meta().config.clone();
    config.insert("models_dir".into(), json!(model.parent()?.to_string_lossy()));
    config.insert("model".into(), json!(model.file_name()?.to_string_lossy()));
    config.insert("threads".into(), json!(2));
    Some((config, engine))
}

#[tokio::test]
async fn ai005_real_whisper_transcribes_english_with_timestamps() {
    let Some((config, engine)) = real_whisper() else {
        eprintln!("skipped: set HEIMDALL_TEST_WHISPER_MODEL to a Whisper model");
        return;
    };
    for (path, mime) in [(ogg(), "audio/ogg"), (mp4(), "video/mp4")] {
        let tmp = tempfile::tempdir().unwrap();
        let ctx =
            FakeContext::new(&adapter()).with_scratch(tmp.path().join("scratch")).with_config(config.clone());
        let sha = ctx.add_evidence(&path, mime, "upload").unwrap().reference.sha256.to_string();
        let summary = adapter().with_engine(&engine).run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
        assert!(summary.tool_version.unwrap().starts_with("faster-whisper 1.2.1"));
        let result = &ctx.results()[0];
        assert_eq!(result["language"], "en");
        let text = result["text"].as_str().unwrap().to_lowercase();
        // tiny on espeak-ng hears e.g. "the meeting in at the old harbor at i look like tomorrow
        // morning, bring the document and the blue car."; check the words it gets right
        for word in ["meeting", "harbo", "tomorrow morning", "document", "blue car"] {
            assert!(text.contains(word), "{word}: {text}");
        }
        let starts: Vec<f64> =
            result["segments"].as_array().unwrap().iter().map(|s| s["start_s"].as_f64().unwrap()).collect();
        assert!(starts.windows(2).all(|w| w[0] <= w[1]));
        assert!((0.5..=2.0).contains(&starts[0])); // speech starts after 1 s of silence
        let last_end = result["segments"].as_array().unwrap().last().unwrap()["end_s"].as_f64().unwrap();
        assert!(last_end <= 10.0);
        assert!(ctx.blob(result["transcript_sha256"].as_str().unwrap()).unwrap().starts_with(b"WEBVTT\n\n"));
    }
}
