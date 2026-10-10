"""media_transcribe tests (08 §3 Media): AI-005 on English speech from espeak-ng, the pure parts on
engine output, and the adapter with real ffmpeg and a stand-in engine. The tests with a real Whisper
model need HEIMDALL_TEST_WHISPER_MODEL (a CTranslate2 model directory; CI downloads `tiny`); they
skip without it locally and fail without it in CI.

Fixtures (made 2026-10-10):
- 2026-10-10_harbour_speech.ogg: `espeak-ng -v en-us -s 140` saying "The meeting is at the old harbour
  at nine o'clock tomorrow morning. Bring the documents and the blue car.", after 1 s of silence and
  followed by 1.5 s, Opus 24 kb/s mono (9.9 s).
- 2026-10-10_harbour_speech.mp4: the same audio (AAC) under a plain 320x180 H.264 picture.
- 2026-10-10_harbour_speech.engine.jsonl: engine output in the shape faster-whisper 1.2 produces for
  it, written by hand (with a blank segment, which Whisper sometimes emits).
"""

from __future__ import annotations

import hashlib
import os
import subprocess
import sys
from pathlib import Path

import pytest

from heimdall.adapters.media_transcribe import ADAPTER
from heimdall.adapters.media_transcribe import adapter as adapter_module
from heimdall.adapters.media_transcribe.adapter import MediaTranscribe, TranscribeInput, Transcript
from heimdall.adapters.media_transcribe.parse import (
    EngineError,
    Info,
    Segment,
    decode_argv,
    engine_argv,
    parse_line,
    parse_probe,
    text_of,
    timestamp,
    to_vtt,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput, SourceUnavailable

FIXTURES = Path(__file__).parent / "fixtures"
OGG = FIXTURES / "2026-10-10_harbour_speech.ogg"
MP4 = FIXTURES / "2026-10-10_harbour_speech.mp4"
ENGINE_OUT = FIXTURES / "2026-10-10_harbour_speech.engine.jsonl"
SILENT_VIDEO = Path(__file__).parents[1] / "media_keyframes/fixtures/2026-10-04_four_scenes.mp4"
REAL_MODEL = os.environ.get("HEIMDALL_TEST_WHISPER_MODEL")


# ---- pure parts ----


def parsed() -> list[Info | Segment]:
    items = [parse_line(line) for line in ENGINE_OUT.read_text().splitlines()]
    return [i for i in items if i is not None]


def test_ai005_engine_lines_become_timed_segments() -> None:
    info, *segments = parsed()
    assert info == Info("en", 0.9871, 9.879)
    assert [s.text for s in segments if isinstance(s, Segment)] == [
        "The meeting is at the old harbour at nine o'clock tomorrow morning.",
        "Bring the documents and the blue car.",
    ]  # the blank segment is dropped, text is trimmed
    first = segments[0]
    assert isinstance(first, Segment) and (first.start_s, first.end_s) == (1.0, 5.12)
    assert parse_line("UserWarning: something from a library") is None
    with pytest.raises(EngineError, match="no language 'xx'") as err:
        parse_line('{"type": "error", "kind": "language", "message": "Whisper has no language \'xx\'"}')
    assert err.value.kind == "language"


def test_transcript_as_webvtt_and_text() -> None:
    segments = [s for s in parsed() if isinstance(s, Segment)]
    assert to_vtt(segments) == (
        "WEBVTT\n\n"
        "00:00:01.000 --> 00:00:05.120\n"
        "The meeting is at the old harbour at nine o'clock tomorrow morning.\n\n"
        "00:00:05.400 --> 00:00:08.380\nBring the documents and the blue car.\n"
    )
    assert timestamp(3723.4567) == "01:02:03.457"
    tricky = Segment(start_s=0, end_s=1, text="a --> b", avg_logprob=0, no_speech_prob=0)
    assert "a -> b" in to_vtt([tricky])  # a cue's text may not contain the arrow
    assert text_of(segments).count("\n") == 1


def test_arguments_and_probe() -> None:
    assert decode_argv("ffmpeg", "/in.mp4", "/a.wav")[5:9] == [
        "-protocol_whitelist",
        "file,pipe",
        "-i",
        "/in.mp4",
    ]
    argv = engine_argv(
        "/py", "/engine.py", "/models/small", "/a.wav",
        language=None, task="translate", compute_type="int8", threads=2, beam_size=5, vad=True,
    )  # fmt: skip
    assert argv[:3] == ["/py", "-I", "/engine.py"] and argv[-1] == "/a.wav"
    assert "--language" not in argv and argv[argv.index("--task") + 1] == "translate"
    with_lang = engine_argv(
        "/py", "/e.py", "/m", "/a.wav",
        language="ru", task="transcribe", compute_type="int8", threads=2, beam_size=5, vad=False,
    )  # fmt: skip
    assert with_lang[-3:] == ["--language", "ru", "/a.wav"] and "off" in with_lang
    streams = '[{"index": 0, "codec_type": "video"}, {"index": 1, "codec_type": "audio"}]'
    probe = parse_probe(f'{{"streams": {streams}, "format": {{"duration": "9.879000"}}}}')
    assert probe.has_audio and probe.duration_s == 9.879
    assert not parse_probe('{"streams": [{"codec_type": "video"}], "format": {}}').has_audio


def test_engine_rejects_unknown_language_and_bad_audio(tmp_path: Path) -> None:
    run = [sys.executable, "-I", adapter_module.ENGINE, "--model", str(tmp_path)]
    out = subprocess.run([*run, "--language", "xx", "a.wav"], capture_output=True, text=True, check=False)
    assert out.returncode == 2 and '"kind": "language"' in out.stdout
    out = subprocess.run([*run, str(OGG)], capture_output=True, text=True, check=False)
    assert out.returncode == 2 and '"kind": "audio"' in out.stdout  # Ogg, not the decoded WAV
    version = subprocess.run([sys.executable, "-I", adapter_module.ENGINE, "--version"], capture_output=True,
                             text=True, check=True)  # fmt: skip
    assert version.stdout.startswith("faster-whisper 1.2.1 (ctranslate2 ")


# ---- the adapter with real ffmpeg and a stand-in engine ----


@pytest.fixture
def stand_in(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> tuple[dict[str, object], Path]:
    """A model directory with a dummy model.bin, and an engine that checks its WAV and replays the
    recorded output (or what STAND_IN_OUT holds)."""
    models = tmp_path / "models"
    (models / "small").mkdir(parents=True)
    (models / "small" / "model.bin").write_bytes(b"weights")
    script = tmp_path / "engine.py"
    out = tmp_path / "engine_out.jsonl"
    out.write_text(ENGINE_OUT.read_text())
    script.write_text(
        "import sys, wave, pathlib\n"
        "if '--version' in sys.argv: print('faster-whisper 1.2.1 (ctranslate2 4.8.2)'); sys.exit(0)\n"
        f"pathlib.Path({str(tmp_path / 'argv.txt')!r}).write_text('\\n'.join(sys.argv[1:]))\n"
        "with wave.open(sys.argv[-1]) as w:\n"
        "    assert (w.getnchannels(), w.getframerate(), w.getsampwidth()) == (1, 16000, 2)\n"
        f"sys.stdout.write(pathlib.Path({str(out)!r}).read_text())\n"
    )
    monkeypatch.setattr(adapter_module, "ENGINE", str(script))
    monkeypatch.setattr(MediaTranscribe, "_version", None)
    monkeypatch.setattr(MediaTranscribe, "_model_sha256", {})
    config = {**ADAPTER.meta.config, "models_dir": str(models)}
    return config, out


def context(tmp_path: Path, config: dict[str, object], path: Path, mime: str) -> tuple[FakeContext, str]:
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch", config=config)
    return ctx, ctx.add_evidence(path, mime=mime).ref.sha256


async def test_ai005_evd008_video_speech_becomes_vtt_derived_evidence(
    tmp_path: Path, stand_in: tuple[dict[str, object], Path]
) -> None:
    config, _ = stand_in
    ctx, sha = context(tmp_path, config, MP4, "video/mp4")
    summary = await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha))
    assert summary.results == 1 and summary.evidence == 1
    assert summary.message == "2 segments of speech (en)" and summary.tool_version
    result = ctx.results[0]
    assert isinstance(result, Transcript) and result.transcript_sha256
    assert result.language == "en" and result.language_probability == 0.9871 and result.duration_s == 9.879
    assert result.text.startswith("The meeting is at the old harbour") and len(result.segments) == 2
    capture = ctx.captures[0]
    assert capture["derived_from"] == sha and capture["mime"] == "text/vtt"
    transform = capture["transform"]
    assert transform["op"] == "transcribe" and transform["tool"] == "faster-whisper"
    assert (
        transform["model"] == "small" and transform["model_sha256"] == hashlib.sha256(b"weights").hexdigest()
    )
    assert transform["params"] == {
        "compute_type": "int8", "threads": 4, "beam_size": 5, "vad": True,
        "task": "transcribe", "language": None,
    }  # fmt: skip
    vtt = ctx.blobs[result.transcript_sha256]
    assert vtt.startswith(b"WEBVTT\n\n00:00:01.000 --> 00:00:05.120\n")
    argv = (tmp_path / "argv.txt").read_text().splitlines()
    assert argv[argv.index("--model") + 1] == config["models_dir"] + "/small"  # type: ignore[operator]


async def test_language_and_translation_are_passed_through(
    tmp_path: Path, stand_in: tuple[dict[str, object], Path]
) -> None:
    config, _ = stand_in
    config["vad"] = "false"  # as it arrives from HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__VAD
    ctx, sha = context(tmp_path, config, OGG, "audio/ogg")
    await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha, language="en", task="translate"))
    argv = (tmp_path / "argv.txt").read_text().splitlines()
    assert argv[argv.index("--language") + 1] == "en" and argv[argv.index("--task") + 1] == "translate"
    assert argv[argv.index("--vad") + 1] == "off"
    result = ctx.results[0]
    assert isinstance(result, Transcript) and result.task == "translate"
    assert result.language_probability is None  # given, not detected
    assert ctx.captures[0]["original_name"].endswith(".en.vtt")


async def test_video_without_audio_or_speech_gives_an_empty_result(
    tmp_path: Path, stand_in: tuple[dict[str, object], Path]
) -> None:
    config, out = stand_in
    ctx, sha = context(tmp_path, config, SILENT_VIDEO, "video/mp4")
    summary = await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha))
    result = ctx.results[0]
    assert isinstance(result, Transcript) and result.segments == [] and result.language is None
    assert summary.message == "no audio track" and ctx.captures == []
    out.write_text('{"type": "info", "language": "en", "language_probability": 0.4, "duration": 9.9}\n')
    ctx, sha = context(tmp_path, config, OGG, "audio/ogg")
    summary = await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha))
    assert summary.message == "no speech found" and summary.evidence == 0 and ctx.captures == []


async def test_rejects_what_is_not_media_of_the_case_and_a_missing_model(
    tmp_path: Path, stand_in: tuple[dict[str, object], Path]
) -> None:
    config, out = stand_in
    ctx, sha = context(tmp_path, config, OGG, "audio/ogg")
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, TranscribeInput(media_sha256="0" * 64))
    note = tmp_path / "note.txt"
    note.write_text("not audio")
    item = ctx.add_evidence(note, mime="text/plain")
    with pytest.raises(InvalidInput, match="not audio or video"):
        await ADAPTER.run(ctx, TranscribeInput(media_sha256=item.ref.sha256))
    broken = tmp_path / "broken.mp3"
    broken.write_bytes(b"ID3" + b"\x00" * 64)
    item = ctx.add_evidence(broken, mime="audio/mpeg")
    with pytest.raises(InvalidInput, match=r"ffprobe can't read|can't decode"):
        await ADAPTER.run(ctx, TranscribeInput(media_sha256=item.ref.sha256))
    out.write_text('{"type": "error", "kind": "language", "message": "Whisper has no language \'zz\'"}\n')
    with pytest.raises(InvalidInput, match="no language 'zz'"):
        await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha, language="zz"))
    missing = FakeContext(ADAPTER, scratch=tmp_path / "s2", config={**config, "model": "large-v3"})
    sha = missing.add_evidence(OGG, mime="audio/ogg").ref.sha256
    with pytest.raises(SourceUnavailable, match="no Whisper model"):
        await ADAPTER.run(missing, TranscribeInput(media_sha256=sha))
    health = await ADAPTER.healthcheck(missing)
    assert not health.ok


async def test_core005_cancelled_run_stops_cleanly(
    tmp_path: Path, stand_in: tuple[dict[str, object], Path]
) -> None:
    config, _ = stand_in
    ctx, sha = context(tmp_path, config, OGG, "audio/ogg")
    ctx.cancelled.set()
    summary = await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha))
    assert summary.message == "cancelled" and ctx.captures == [] and ctx.results == []


# ---- real Whisper (tiny in CI) ----

needs_model = pytest.mark.skipif(
    not REAL_MODEL and not os.environ.get("CI"), reason="set HEIMDALL_TEST_WHISPER_MODEL to a Whisper model"
)


@pytest.fixture
def real_model(monkeypatch: pytest.MonkeyPatch) -> dict[str, object]:
    assert REAL_MODEL, "CI must download a Whisper model and set HEIMDALL_TEST_WHISPER_MODEL"
    model = Path(REAL_MODEL)
    monkeypatch.setattr(MediaTranscribe, "_version", None)
    return {**ADAPTER.meta.config, "models_dir": str(model.parent), "model": model.name, "threads": 2}


@needs_model
@pytest.mark.parametrize(("fixture", "mime"), [(OGG, "audio/ogg"), (MP4, "video/mp4")])
async def test_ai005_real_whisper_transcribes_english_with_timestamps(
    tmp_path: Path, real_model: dict[str, object], fixture: Path, mime: str
) -> None:
    ctx, sha = context(tmp_path, real_model, fixture, mime)
    summary = await ADAPTER.run(ctx, TranscribeInput(media_sha256=sha))
    assert summary.tool_version and summary.tool_version.startswith("faster-whisper 1.2.1")
    result = ctx.results[0]
    assert isinstance(result, Transcript) and result.transcript_sha256 and result.language == "en"
    text = result.text.lower()
    # tiny on espeak-ng hears e.g. "the meeting in at the old harbor at i look like tomorrow morning,
    # bring the document and the blue car."; check the words it gets right
    assert all(word in text for word in ("meeting", "harbo", "tomorrow morning", "document", "blue car"))
    starts = [s.start_s for s in result.segments]
    assert starts == sorted(starts) and 0.5 <= starts[0] <= 2.0  # speech starts after 1 s of silence
    assert result.segments[-1].end_s <= 10.0
    assert ctx.blobs[result.transcript_sha256].startswith(b"WEBVTT\n\n")
