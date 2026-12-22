"""A stand-in for faster-whisper and ctranslate2, and the cases both engines are run on.

The parity generator (in the history, see `scripts/rust_parity/README.md`) ran the Python reference
engine on these cases and wrote what it printed; `test_transcribe.py` runs `heimdall_transcribe.py` on the
same cases and must print the same. The stand-in records what the engine asked of the library (the
model's options, the transcription's options, the audio it was handed), so the comparison also covers
how the CLI drives faster-whisper, not only what it prints.

Its output is made up but deterministic: the segments follow from the audio's length and samples, and
the floats carry more digits than the engine keeps, so its rounding is part of what is compared.
"""

from __future__ import annotations

import contextlib
import io
import math
import struct
import sys
import types
import wave
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

VERSION = "1.2.1"
CT2_VERSION = "4.8.2"
LANGUAGE_CODES = ("en", "ru", "ar", "de", "fr", "zh", "uk", "es")


class Recorder:
    """What the engine asked of the stand-in library during one case."""

    def __init__(self, fail_load: str | None = None) -> None:
        self.calls: list[dict[str, Any]] = []
        self.fail_load = fail_load


def _segments(audio: Any, language: str | None, task: str, vad: bool) -> Iterator[Any]:
    n = len(audio)
    seconds = n / 16000
    peak = float(abs(audio).max()) if n else 0.0
    count = max(0, int(seconds // 1.5))
    for i in range(count):
        start = i * 1.5 + (0.0 if vad else 0.012345678)
        end = start + 1.234567891
        if i == 1:
            text = " "  # Whisper sometimes emits a blank segment
        elif task == "translate":
            text = f" Translated piece {i}."
        else:
            text = f' Piece {i} at {peak:.5f}, «{language or "auto"}» ünïcode 港口 "quoted"\n'
        yield types.SimpleNamespace(
            start=start,
            end=end,
            text=text,
            avg_logprob=-0.123456789 * (i + 1),
            no_speech_prob=0.0123456789 * i,
        )


def install(recorder: Recorder) -> Callable[[], None]:
    """Put the stand-in modules into `sys.modules`; returns a function that takes them out again."""

    class WhisperModel:
        def __init__(self, model_size_or_path: str, **kwargs: Any) -> None:
            recorder.calls.append({"call": "WhisperModel", "model": model_size_or_path, **kwargs})
            if recorder.fail_load:
                raise RuntimeError(recorder.fail_load)

        def transcribe(self, audio: Any, **kwargs: Any) -> tuple[Iterator[Any], Any]:
            recorder.calls.append(
                {
                    "call": "transcribe",
                    "audio_dtype": str(audio.dtype),
                    "audio_len": len(audio),
                    "audio_sum": repr(float(audio.astype("float64").sum())),
                    **kwargs,
                }
            )
            language = kwargs.get("language")
            info = types.SimpleNamespace(
                language=language or "en",
                language_probability=1.0 if language else 0.987654321,
                duration=len(audio) / 16000 + 0.0004321,
            )
            task = kwargs.get("task", "transcribe")
            return _segments(audio, language, task, kwargs.get("vad_filter", False)), info

    fw = types.ModuleType("faster_whisper")
    fw.__version__ = VERSION  # type: ignore[attr-defined]
    fw.WhisperModel = WhisperModel  # type: ignore[attr-defined]
    tok = types.ModuleType("faster_whisper.tokenizer")
    tok._LANGUAGE_CODES = LANGUAGE_CODES  # type: ignore[attr-defined]
    fw.tokenizer = tok  # type: ignore[attr-defined]
    ct2 = types.ModuleType("ctranslate2")
    ct2.__version__ = CT2_VERSION  # type: ignore[attr-defined]
    names = {"faster_whisper": fw, "faster_whisper.tokenizer": tok, "ctranslate2": ct2}
    saved = {name: sys.modules.get(name) for name in names}
    sys.modules.update(names)

    def uninstall() -> None:
        for name, module in saved.items():
            if module is None:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = module

    return uninstall


# ---- audio files the cases read ----


def _wav(path: Path, *, seconds: float, rate: int = 16000, channels: int = 1, width: int = 2) -> None:
    frames = int(seconds * rate)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(width)
        w.setframerate(rate)
        if width == 1:  # 8-bit WAV is unsigned; silence is 128
            w.writeframes(bytes([128]) * frames * channels)
            return
        data = bytearray()
        for i in range(frames):
            sample = int(12000 * math.sin(i / 7.0) * math.sin(i / 3001.0))
            data += struct.pack("<h", sample) * channels
        w.writeframes(bytes(data))


def write_audio(directory: Path) -> None:
    """The audio files the cases name, written the same way on every run."""
    _wav(directory / "speech.wav", seconds=7.3)
    _wav(directory / "long.wav", seconds=31.0)
    _wav(directory / "short.wav", seconds=0.4)
    _wav(directory / "silence.wav", seconds=0.0)
    _wav(directory / "stereo.wav", seconds=1.0, channels=2)
    _wav(directory / "8k.wav", seconds=1.0, rate=8000)
    _wav(directory / "8bit.wav", seconds=1.0, width=1)
    (directory / "audio.ogg").write_bytes(b"OggS\x00\x02" + bytes(58))
    (directory / "empty.wav").write_bytes(b"")
    (directory / "truncated.wav").write_bytes((directory / "speech.wav").read_bytes()[:30])


# name, argv, model load failure
M = ["--model", "models/small"]
CASES: list[tuple[str, list[str], str | None]] = [
    ("version", ["--version"], None),
    ("version_with_other_args", ["--version", "--model", "x", "a.wav"], None),
    ("no_arguments", [], None),
    ("no_audio", M, None),
    ("no_model", ["speech.wav"], None),
    ("bad_task", [*M, "--task", "summarise", "speech.wav"], None),
    ("bad_vad", [*M, "--vad", "yes", "speech.wav"], None),
    ("bad_threads", [*M, "--threads", "four", "speech.wav"], None),
    ("unknown_language", [*M, "--language", "xx", "speech.wav"], None),
    ("unknown_language_before_audio_check", [*M, "--language", "klingon", "missing.wav"], None),
    ("missing_audio", [*M, "missing.wav"], None),
    ("ogg_not_wav", [*M, "audio.ogg"], None),
    ("empty_file", [*M, "empty.wav"], None),
    ("truncated_wav", [*M, "truncated.wav"], None),
    ("stereo", [*M, "stereo.wav"], None),
    ("eight_khz", [*M, "8k.wav"], None),
    ("eight_bit", [*M, "8bit.wav"], None),
    ("defaults", [*M, "speech.wav"], None),
    ("language_given", [*M, "--language", "ru", "speech.wav"], None),
    ("translate", [*M, "--task", "translate", "--language", "ar", "speech.wav"], None),
    ("vad_off", [*M, "--vad", "off", "speech.wav"], None),
    (
        "all_options",
        [
            "--model",
            "/models/whisper/medium",
            "--task",
            "transcribe",
            "--compute-type",
            "float32",
            "--threads",
            "2",
            "--beam-size",
            "1",
            "--vad",
            "on",
            "--language",
            "de",
            "long.wav",
        ],
        None,
    ),
    (
        "adapter_order",
        [
            *M,
            "--task",
            "transcribe",
            "--compute-type",
            "int8",
            "--threads",
            "4",
            "--beam-size",
            "5",
            "--vad",
            "on",
            "long.wav",
        ],
        None,
    ),
    ("short_audio_no_segments", [*M, "short.wav"], None),
    ("no_frames", [*M, "silence.wav"], None),
    ("model_load_fails", [*M, "speech.wav"], "Unable to open file 'model.bin' in model 'models/small'"),
]


def run_case(main: Callable[[list[str]], int], argv: list[str], fail_load: str | None) -> dict[str, Any]:
    """Run one engine's `main` on `argv` with the stand-in library; what it printed and asked for.

    The current directory must hold the files of `write_audio`. Usage errors print argparse's message
    to stderr, which names the program; only the exit code is kept for them.
    """
    recorder = Recorder(fail_load)
    uninstall = install(recorder)
    out = io.StringIO()
    err = io.StringIO()
    result: dict[str, Any] = {}
    try:
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                result["exit"] = main(argv)
            except SystemExit as exc:
                result["exit"] = exc.code
            except Exception as exc:  # an uncaught error ends the process with a traceback, code 1
                result["exit"] = 1
                result["raised"] = f"{type(exc).__name__}: {exc}"
    finally:
        uninstall()
    result["stdout"] = out.getvalue().splitlines()
    result["calls"] = recorder.calls
    return result
