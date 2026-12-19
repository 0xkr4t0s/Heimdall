"""Parity fixtures for the `heimdall-adapter-media-transcribe` crate (card A11, ADR-0043), written by
the Python reference adapter `heimdall/adapters/media_transcribe/` run on its own test kit
(`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-media-transcribe/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_transcribe_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

The runs use neither the real ffmpeg nor Whisper: `ffmpeg_bin`, `ffprobe_bin` and the engine point
at `fake_tool.sh` (written beside the fixtures), installed in a case directory as `ffprobe`,
`ffmpeg` and `heimdall-transcribe`, which replays what that directory holds (version line, ffprobe
answer, ffmpeg's progress lines and exit code, whether it writes the WAV, the engine's lines, stderr
and exit code) and logs each call, the engine's environment and working directory. The reference
starts its engine as `python -I engine.py ...`; the Rust port starts `heimdall-transcribe ...`
(card R24) with the same arguments after the program, so the generator hands the reference's
`engine_argv` and `tool_version` the fake in place of `python -I engine.py`.

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point
`MEDIA_TRANSCRIBE_PARITY_DIR` at DIR to run the Rust tests on them). Without it the seed is fixed,
so a rerun writes the same files.

What it writes (floats that JSON can't hold are written "nan", "inf", "-inf"):
- `inputs.json`: `TranscribeInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: the pure functions (`parse_line`, `parse_probe`, `out_time_s`, `timestamp`, the
  adapter's `_clock`, `to_vtt`, `text_of`, the three argument lists, the model path) on made-up
  arguments; an exception is recorded by what the adapter does with it.
- `runs.json`: runs of the adapter on `FakeContext` against the fake tools: results, progress calls,
  captures (digest, mime, parent, name, transform, bytes), the tools' calls and the summary, the
  typed error, or the class of an exception the reference doesn't catch (`crash`).
- `fake_tool.sh`: the fake ffprobe, ffmpeg and engine.
"""

# ruff: noqa: E501 (the cases are JSON lines and answers, one per line as the tools print them)

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import math
import random
import shutil
import sys
import tempfile
from pathlib import Path, PurePosixPath
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.media_transcribe import ADAPTER
from heimdall.adapters.media_transcribe import adapter as adapter_module
from heimdall.adapters.media_transcribe.adapter import MediaTranscribe, TranscribeInput, _clock
from heimdall.adapters.media_transcribe.parse import (
    EngineError,
    Info,
    Segment,
    decode_argv,
    engine_argv,
    out_time_s,
    parse_line,
    parse_probe,
    probe_argv,
    text_of,
    timestamp,
    to_vtt,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-media-transcribe" / "tests" / "fixtures"
MEDIA = b"not really audio, the fake tools never read it\n"
MEDIA_SHA = hashlib.sha256(MEDIA).hexdigest()
REAL_LINES = (
    ROOT / "backend/heimdall/adapters/media_transcribe/fixtures/2026-10-10_harbour_speech.engine.jsonl"
)

FAKE_TOOL = r"""#!/bin/sh
# Fake ffprobe, ffmpeg and heimdall-transcribe for the media_transcribe parity runs: replays what
# its directory holds and logs each call.
D=$(dirname "$0")
T=$(basename "$0")
echo "$T $*" >> "$D/calls.log"
case $T in
ffprobe) cat "$D/probe.out"; cat "$D/probe.err" >&2; exit "$(cat "$D/probe.code")";;
ffmpeg)
  for a in "$@"; do last=$a; done
  if [ -f "$D/ffmpeg.wav" ]; then cp "$D/ffmpeg.wav" "$last"; fi
  cat "$D/ffmpeg.out"; cat "$D/ffmpeg.err" >&2; exit "$(cat "$D/ffmpeg.code")";;
esac
if [ "$1" = "--version" ]; then cat "$D/version.out"; exit "$(cat "$D/version.code")"; fi
{
  echo "cwd=$(pwd)"; echo "HOME=$HOME"; echo "LANG=$LANG"; echo "LC_ALL=$LC_ALL"
  echo "PYTHONUNBUFFERED=$PYTHONUNBUFFERED"; echo "NO_COLOR=$NO_COLOR"
  echo "HF_HUB_OFFLINE=$HF_HUB_OFFLINE"; echo "HF_HUB_DISABLE_TELEMETRY=$HF_HUB_DISABLE_TELEMETRY"
  echo "OMP_NUM_THREADS=$OMP_NUM_THREADS"
} > "$D/engine.env"
cat "$D/engine.out"; cat "$D/engine.err" >&2; exit "$(cat "$D/engine.code")"
"""


def fl(x: float) -> float | str:
    """A float as the fixtures hold it."""
    if math.isnan(x):
        return "nan"
    if math.isinf(x):
        return "inf" if x > 0 else "-inf"
    return x


def clean(value: Any) -> Any:
    """What the Rust test kit holds for a value Python keeps raw: NaN and infinity become null, as
    `serde_json` writes them."""
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, dict):
        return {k: clean(v) for k, v in value.items()}
    if isinstance(value, list):
        return [clean(v) for v in value]
    return value


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

SHAS = [
    MEDIA_SHA,
    "0" * 64,
    "a" * 64,
    "A" * 64,
    "0" * 63,
    "0" * 65,
    "g" * 64,
    "0" * 64 + "\n",
    "",
    1,
    None,
    True,
    [],
]
LANGUAGES = [
    "en",
    "ru",
    "haw",
    "yue",
    "",
    "e",
    "engl",
    "EN",
    "En",
    "e1",
    "en\n",
    " en",
    "é\u00e9",
    "\u0435n",
    1,
    True,
    [],
    {},
    None,
]
TASKS = [
    "transcribe",
    "translate",
    "Transcribe",
    "TRANSLATE",
    "",
    "translate ",
    "both",
    1,
    0,
    True,
    None,
    [],
    {},
]
FIELDS: dict[str, list[Any]] = {"media_sha256": SHAS, "language": LANGUAGES, "task": TASKS}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "x", 1, True, {}, {"media_sha256": MEDIA_SHA, "extra": 1}]
    for name, values in FIELDS.items():
        for value in values:
            cases.append({"media_sha256": MEDIA_SHA, name: value})
    for _ in range(200 * k):
        raw: dict[str, Any] = {}
        for name, values in FIELDS.items():
            if rng.random() < 0.8:
                raw[name] = rng.choice(values)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = TranscribeInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- pure parts ----------

BIG = "9" * 400
LINES = [
    *REAL_LINES.read_text().splitlines(),
    "",
    "   ",
    "UserWarning: something from a library",
    "null",
    "[1, 2]",
    '"text"',
    "1",
    "{}",
    '{"type": "info"}',
    '{"type": "info", "language": "en", "language_probability": 0.5}',
    '{"type": "info", "language": "en", "language_probability": 0.5, "duration": 3}',
    '{"type": "info", "language": "en", "language_probability": "0.5", "duration": " 3_0 "}',
    '{"type": "info", "language": "en", "language_probability": "x", "duration": 3}',
    '{"type": "info", "language": "en", "language_probability": null, "duration": 3}',
    '{"type": "info", "language": "en", "language_probability": [], "duration": 3}',
    '{"type": "info", "language": "en", "language_probability": true, "duration": false}',
    f'{{"type": "info", "language": "en", "language_probability": {BIG}, "duration": 3}}',
    f'{{"type": "info", "language_probability": {BIG}, "duration": 3}}',
    '{"type": "info", "language": 12, "language_probability": 1, "duration": 1e999}',
    '{"type": "info", "language": null, "language_probability": NaN, "duration": -Infinity}',
    '{"type": "info", "language": ["e", 1, null, 1.5, {"k": true}], "language_probability": 1, "duration": 2}',
    '{"type": "info", "language": "\u0661\u0662", "language_probability": "\u0661.\u0665", "duration": "\u2003 7 \u2003"}',
    '{"type": "info", "language": "en", "language_probability": "Infinity", "duration": "-nan"}',
    '{"type": "info", "language": "en", "language_probability": 1E400, "duration": 1e-400}',
    '{"type": "segment", "start": 0, "end": 1, "text": "  hello\\n\\tworld  ", "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": "\u3000\u2028\x1c", "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": "", "avg_logprob": "x", "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": " ", "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": "a", "no_speech_prob": 0}',
    '{"type": "segment", "end": 1, "text": "a", "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": "1.5", "end": "2e0", "text": "a", "avg_logprob": "-0.5", "no_speech_prob": "1_0"}',
    '{"type": "segment", "start": null, "end": 1, "text": "a", "avg_logprob": 0, "no_speech_prob": 0}',
    f'{{"type": "segment", "start": {BIG}, "end": 1, "text": "a", "avg_logprob": 0, "no_speech_prob": 0}}',
    '{"type": "segment", "start": 0, "end": 1, "text": 42, "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": null, "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": [" a ", "b"], "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": {"x": "it\'s"}, "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": true, "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": 1.0, "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": 1e22, "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": NaN, "end": Infinity, "text": "a", "avg_logprob": -Infinity, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": "a --> b", "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "start": 0, "end": 1, "text": "\\u00e9\\ud83d\\ude00", "avg_logprob": 0, "no_speech_prob": 0}',
    '{"type": "segment", "type": "info", "language": "en", "language_probability": 1, "duration": 2}',
    '{"type": "error", "kind": "language", "message": "Whisper has no language \'xx\'"}',
    '{"type": "error", "kind": "audio", "message": "not a 16 kHz mono WAV"}',
    '{"type": "error"}',
    '{"type": "error", "kind": 1, "message": null}',
    '{"type": "error", "kind": ["a"], "message": {"m": 1.5}}',
    '{"type": "Error", "kind": "language"}',
    '{"type": 1}',
    '{"type": null}',
    '{"type": ["info"]}',
    '{"type": "info", "language": "en", "language_probability": 1, "duration": 2} trailing',
    '  {"type": "info", "language": "en", "language_probability": 1, "duration": 2}',
    '\ufeff{"type": "info", "language": "en", "language_probability": 1, "duration": 2}',
    '{"type": "info", "language": "en", "language_probability": 1, "duration": ' + "1" * 4301 + "}",
    '{"type": "info", "language": "en", "language_probability": 1, "duration": ' + "1" * 4300 + "}",
]


def line_outcome(line: str) -> dict[str, Any]:
    out: dict[str, Any] = {"line": line}
    try:
        item = parse_line(line)
    except EngineError as e:
        out["engine"] = {"kind": e.kind, "message": str(e)}
        return out
    except (KeyError, TypeError, ValueError):
        out["skipped"] = True
        return out
    except Exception:  # what the adapter's callback doesn't catch
        out["crash"] = True
        return out
    if isinstance(item, Info):
        out["info"] = {
            "language": item.language,
            "language_probability": fl(item.language_probability),
            "duration_s": fl(item.duration_s),
        }
    elif isinstance(item, Segment):
        out["segment"] = {
            "start_s": fl(item.start_s),
            "end_s": fl(item.end_s),
            "text": item.text,
            "avg_logprob": fl(item.avg_logprob),
            "no_speech_prob": fl(item.no_speech_prob),
        }
    else:
        out["nothing"] = True
    return out


PROBES = [
    '{"streams": [{"index": 0, "codec_type": "video"}, {"index": 1, "codec_type": "audio"}], "format": {"duration": "9.879000"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "9.9"}}',
    '{"streams": [{"codec_type": "video"}], "format": {}}',
    '{"streams": [{"codec_type": "audio"}, 1], "format": {}}',
    '{"streams": [1, {"codec_type": "audio"}], "format": {}}',
    '{"streams": [{"codec_type": "Audio"}], "format": {}}',
    '{"streams": [{"codec_type": ["audio"]}], "format": {}}',
    '{"streams": [], "format": {"duration": "60"}}',
    '{"streams": {}, "format": {"duration": "60"}}',
    '{"streams": {"a": 1}, "format": {"duration": "60"}}',
    '{"streams": "x"}',
    '{"streams": 0}',
    '{"streams": 1}',
    '{"streams": true}',
    '{"streams": null}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": ""}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "N/A"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "n/a"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "0"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": 0}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": 30}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": 30.5}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": true}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": null}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": " 12.5 "}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "NaN"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "-inf"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "-60"}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": NaN}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": "\u0661\u0662"}}',
    f'{{"streams": [{{"codec_type": "audio"}}], "format": {{"duration": {BIG}}}}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": [1]}}',
    '{"streams": [{"codec_type": "audio"}], "format": {"duration": {}}}',
    '{"streams": [{"codec_type": "audio"}], "format": null}',
    '{"streams": [{"codec_type": "audio"}], "format": []}',
    '{"streams": [{"codec_type": "audio"}], "format": "x"}',
    '{"streams": [{"codec_type": "audio"}], "format": [1]}',
    '{"streams": [{"codec_type": "audio"}]}',
    "{}",
    "[]",
    '"x"',
    "1",
    "null",
    "",
    "not json",
    '{"streams": [{"codec_type": "audio"}]} trailing',
    '{"streams": [{"codec_type": "audio"}], "streams": []}',
    "\ufeff{}",
]


def probe_outcome(out: str) -> dict[str, Any]:
    try:
        probe = parse_probe(out)
    except ValueError:
        return {"out": out, "value_error": True}
    except Exception:
        return {"out": out, "crash": True}
    duration = None if probe.duration_s is None else fl(probe.duration_s)
    return {"out": out, "probe": {"has_audio": probe.has_audio, "duration_s": duration}}


OUT_TIME_LINES = [
    "out_time_us=15000000", "out_time_us=0", "out_time_us=-5", "out_time_us=N/A", "out_time_us=",
    "out_time_us= 7 ", "out_time_us=+7", "out_time_us=1_000", "out_time_us=1__0", "out_time_us=_1",
    "out_time_us=\u0661\u0660\u0660", "out_time_us=\uff11\uff12", "out_time_us=1.5", "out_time_us=0x10",
    " out_time_us=5", "out_time_ms=5", "frame=10", "", f"out_time_us={BIG}", f"out_time_us={'9' * 308}",
    f"out_time_us={'9' * 4301}", "out_time_us=9007199254740993", "out_time_us=-0",
]  # fmt: skip


def safe(fn: Any, *args: Any) -> dict[str, Any]:
    try:
        value = fn(*args)
    except Exception:
        return {"crash": True}
    return {"value": fl(value) if isinstance(value, float) else value}


def seconds_values(rng: random.Random, k: int) -> list[float]:
    values = [0.0, -0.0, 0.0005, 0.0015, 0.0025, 1.0, 5.12, 59.4995, 59.9995, 3599.9995, 3600.0, 3723.4567]
    values += [-0.5, -3.5, -60.0, -61.0, -3600.5, 1e9, 1e16, 1e20, 1.5e300, -1e20, 359999.9999, 0.1, 0.7]
    values += [math.nan, math.inf, -math.inf, 2.0**53, 2.0**63, 2.0**64 + 2048]
    values += [rng.uniform(-100, 100_000) for _ in range(40 * k)] + [
        rng.uniform(0, 10) for _ in range(20 * k)
    ]
    values += [round(rng.uniform(0, 7200), rng.randint(0, 4)) for _ in range(20 * k)]
    return values


PATHS = [
    ("/models/whisper", "small"), ("/models/whisper/", "small"), ("/models//whisper/./", "./small/"),
    ("/models", "/abs/small"), ("", "small"), ("", ""), (".", "small"), ("models", ".."), ("//net", "m"),
    ("///net", "m"), ("/", ""), ("/", "x"), ("a/b", "c/d"), ("~/m", "small"), ("/m", "sm all"),
]  # fmt: skip


def parse_fixture(rng: random.Random, k: int) -> dict[str, Any]:
    secs = seconds_values(rng, k)
    vtts = []
    lines = [line_outcome(line) for line in LINES]
    good = [Segment(**{**s["segment"]}) for s in lines if "segment" in s and "nan" not in s["segment"].values()
            and "inf" not in s["segment"].values() and "-inf" not in s["segment"].values()]  # fmt: skip
    for _ in range(20 * k):
        segs = [
            Segment(
                start_s=rng.choice(secs) if rng.random() < 0.3 else rng.uniform(0, 600),
                end_s=rng.uniform(0, 600),
                text=rng.choice(["a", "a --> b", "-->-->", "é \u3000 x", "--->", "line"]),
                avg_logprob=-rng.random(),
                no_speech_prob=rng.random(),
            )
            for _ in range(rng.randint(0, 5))
        ]
        if rng.random() < 0.3:
            segs += good
        try:
            vtt: str | None = to_vtt(segs)
        except Exception:
            vtt = None
        vtts.append(
            {
                "segments": [
                    {"start_s": fl(s.start_s), "end_s": fl(s.end_s), "text": s.text,
                     "avg_logprob": s.avg_logprob, "no_speech_prob": s.no_speech_prob}
                    for s in segs
                ],
                "vtt": vtt,
                "text": text_of(segs),
            }
        )  # fmt: skip
    argvs = []
    names = ["ffmpeg", "/usr/bin/ffprobe", "my tool", "f\u00e9", "/x/v.mp4", "/scratch/audio.wav", "-i"]
    for _ in range(15 * k):
        a, b, c, d = (rng.choice(names) for _ in range(4))
        opts = {
            "language": rng.choice([None, "", "en", "haw"]),
            "task": rng.choice(["transcribe", "translate"]),
            "compute_type": rng.choice(["int8", "float32", "x y"]),
            "threads": rng.randint(-2, 16),
            "beam_size": rng.randint(0, 10),
            "vad": rng.random() < 0.5,
        }
        argvs.append(
            {
                "args": [a, b, c, d],
                "options": opts,
                "probe": probe_argv(a, b),
                "decode": decode_argv(a, b, c),
                "engine": engine_argv("/py", "/engine.py", b, c, **opts)[3:],
            }
        )
    return {
        "lines": lines,
        "probes": [probe_outcome(p) for p in PROBES],
        "out_time": [{"line": line, **safe(out_time_s, line)} for line in OUT_TIME_LINES],
        "timestamp": [{"seconds": fl(s), **safe(timestamp, s)} for s in secs],
        "clock": [{"seconds": fl(s), **safe(_clock, s)} for s in secs],
        "vtt": vtts,
        "argv": argvs,
        "paths": [{"a": a, "b": b, "path": str(PurePosixPath(a) / b), "name": (PurePosixPath(a) / b).name} for a, b in PATHS],
    }  # fmt: skip


# ---------- runs ----------

DEFAULTS: dict[str, Any] = {**ADAPTER.meta.config, "models_dir": "@ROOT@/models"}
VERSION_LINE = "faster-whisper 1.2.1 (ctranslate2 4.8.2)\n"
PROBE_OK = '{"streams": [{"index": 0, "codec_type": "video"}, {"index": 1, "codec_type": "audio"}], "format": {"duration": "9.879000"}}'
PROGRESS = "".join(f"out_time_us={i * 500_000}\nprogress=continue\n" for i in range(1, 20)) + "progress=end\n"
ENGINE_OK = REAL_LINES.read_text()


def tools(**kw: Any) -> dict[str, Any]:
    spec: dict[str, Any] = {
        "version": {"out": VERSION_LINE, "code": 0},
        "probe": {"out": PROBE_OK + "\n", "err": "", "code": 0},
        "ffmpeg": {"out": PROGRESS, "err": "", "code": 0, "wav": True},
        "engine": {"out": ENGINE_OK, "err": "", "code": 0},
    }
    for key, value in kw.items():
        part, _, field = key.partition("__")
        spec[part][field] = value
    return spec


def info(language: str = "en", p: Any = 0.9871, d: Any = 9.879) -> str:
    return json.dumps({"type": "info", "language": language, "language_probability": p, "duration": d}) + "\n"


def seg(start: Any, end: Any, text: Any = "words", lp: Any = -0.2, ns: Any = 0.01) -> str:
    return json.dumps({"type": "segment", "start": start, "end": end, "text": text, "avg_logprob": lp, "no_speech_prob": ns}) + "\n"  # fmt: skip


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        name: str,
        inp: dict[str, Any] | None = None,
        config: dict[str, Any] | None = None,
        evidence: str | None = "audio/ogg",
        cancelled: bool = False,
        engine: str = "@CASE@/heimdall-transcribe",
        model_bin: str | None = "weights",
        **tool_kw: Any,
    ) -> None:
        cases.append(
            {
                "name": name,
                "input": {"media_sha256": MEDIA_SHA, **(inp or {})},
                "config": {**DEFAULTS, **(config or {})},
                "evidence": evidence,
                "cancelled": cancelled,
                "engine": engine,
                "model_bin": model_bin,
                "tools": tools(**tool_kw),
            }
        )

    add("speech in a video", evidence="video/mp4")
    add("speech in audio")
    add("language and translation", {"language": "en", "task": "translate"}, config={"vad": "false"})
    add("language given, transcribed", {"language": "ru"})
    add("translated, detected", {"task": "translate"})
    add("missing evidence", {"media_sha256": "0" * 64})
    add("not audio or video", evidence="text/plain")
    add("image", evidence="image/jpeg")
    add("audio with parameters", evidence="audio/ogg; codecs=opus")
    add("upper-case mime", evidence="Audio/ogg")
    add("cancelled before the tools", cancelled=True)
    add("no model", config={"model": "large-v3"})
    add("model.bin is a directory", model_bin="@DIR@")
    add("models_dir with slashes", config={"models_dir": "@ROOT@//models/./"})
    add("model empty", config={"model": ""})
    add("relative models_dir", config={"models_dir": "nope/models"})
    add("model as a number", config={"model": 3}, model_bin=None)
    add("engine not installed", engine="@CASE@/nope")
    add("version exits non-zero", version__code=1)
    add("version prints nothing", version__out="")
    add("version on two lines", version__out="\n  faster-whisper x \nmore\n")
    add("ffmpeg not installed", config={"ffmpeg_bin": "@CASE@/nope"})
    add("ffprobe not installed", config={"ffprobe_bin": "@CASE@/nope"})
    add("ffprobe fails", probe__code=1, probe__err="  x.ogg: Invalid data found when processing input\n")
    add("ffprobe fails long", probe__code=1, probe__err="e" * 300 + " \u00e9" * 150 + "\n\n")
    add("ffprobe signal-like code", probe__code=255)
    for probe in PROBES:
        add(f"probe {probe!r}", probe__out=probe + "\n")
    add("probe on many lines", probe__out="\n".join(["{"] + ['  "x": 1,'] * 80 + ['  "streams": [{"codec_type": "audio"}]', "}"]) + "\n")  # fmt: skip
    add("no audio track in a video", evidence="video/mp4", probe__out='{"streams": [{"codec_type": "video"}], "format": {"duration": "60.0"}}')  # fmt: skip
    add("no audio track, no duration", probe__out='{"streams": [{"codec_type": "video"}]}')
    add(
        "ffmpeg fails",
        ffmpeg__code=1,
        ffmpeg__err="Stream map '0:a:0' matches no streams.\n" + "\u00e9" * 400,
    )
    add("ffmpeg fails without stderr", ffmpeg__code=69)
    add("ffmpeg writes no wav", ffmpeg__wav=False)
    add("ffmpeg writes no wav, exits 0, says why", ffmpeg__wav=False, ffmpeg__err="odd\n")
    add("no progress lines", ffmpeg__out="")
    add(
        "odd progress lines",
        ffmpeg__out="out_time_us=1\nout_time_us=99999999999\nout_time_us=N/A\nout_time_us=\u0663\u0660\u0660\u0660\u0660\u0660\u0660\n"
        "out_time_us=-5000000\nout_time_us= 1_000_000 \nout_time_ms=5\n",
    )  # fmt: skip
    add("huge progress", ffmpeg__out=f"out_time_us=1\nout_time_us={'9' * 400}\n")
    add("progress, no duration", probe__out='{"streams": [{"codec_type": "audio"}]}')
    add(
        "progress, zero duration",
        probe__out='{"streams": [{"codec_type": "audio"}], "format": {"duration": "0"}}',
    )
    add(
        "progress, negative duration",
        probe__out='{"streams": [{"codec_type": "audio"}], "format": {"duration": "-10"}}',
    )
    add(
        "progress, NaN duration",
        probe__out='{"streams": [{"codec_type": "audio"}], "format": {"duration": "nan"}}',
    )
    add(
        "progress, infinite duration",
        probe__out='{"streams": [{"codec_type": "audio"}], "format": {"duration": "inf"}}',
    )
    add("engine fails", engine__code=1, engine__out="", engine__err="Traceback (most recent call last):\n  ...\nRuntimeError: Unable to open file 'model.bin'\n")  # fmt: skip
    add("engine fails after lines", engine__code=1)
    add("engine prints no info", engine__out=seg(1, 2))
    add("engine prints nothing", engine__out="")
    add("language error", {"language": "zz"}, engine__out='{"type": "error", "kind": "language", "message": "Whisper has no language \'zz\'"}\n', engine__code=2)  # fmt: skip
    add("audio error", engine__out='{"type": "error", "kind": "audio", "message": "not a 16 kHz mono WAV"}\n', engine__code=2)  # fmt: skip
    add("error with no kind", engine__out='{"type": "error"}\n' + ENGINE_OK)
    add(
        "error then success",
        engine__out=ENGINE_OK + '{"type": "error", "kind": "language", "message": "late"}\n',
    )
    add("two errors", engine__out='{"type": "error", "kind": "language", "message": "a"}\n{"type": "error", "kind": "x", "message": "b"}\n')  # fmt: skip
    add("no speech", engine__out=info(p=0.4, d=9.9))
    add("only blank segments", engine__out=info() + seg(0, 1, " ") + seg(1, 2, "\u3000"))
    add(
        "library noise between lines",
        engine__out="UserWarning: x\n" + ENGINE_OK.replace("\n", "\nnoise\n", 1),
    )
    add("skipped lines", engine__out=info() + '{"type": "segment", "start": "x"}\n' + seg(1, 2) + "[1]\n")
    add("two info lines", engine__out=info("en", 0.5, 4) + seg(1, 2) + info("ru", 0.7, 0) + seg(3, 5))
    add("info with zero duration", engine__out=info(d=0) + seg(1, 2) + seg(2, 4))
    add("info with zero duration, none probed", engine__out=info(d=0) + seg(1, 2), probe__out='{"streams": [{"codec_type": "audio"}]}')  # fmt: skip
    add("segment before info", engine__out=seg(1, 2) + info())
    add("segment before info, no duration", engine__out=seg(1, 2) + info(), probe__out='{"streams": [{"codec_type": "audio"}]}')  # fmt: skip
    add("segments past the end", engine__out=info(d=5) + seg(1, 7) + seg(7, 9000))
    add("hour-long clock", engine__out=info(d=7200) + seg(3600, 3723.6) + seg(3723.6, 7199.9))
    add("negative times", engine__out=info() + seg(-3.5, -1) + seg(-0.0004, 0.0005))
    add("NaN end", engine__out=info() + seg(1, "nan"))
    add("infinite end", engine__out=info() + seg(1, "inf"))
    add("NaN start", engine__out=info() + seg("nan", 1))
    add("infinite start, no total", engine__out=info(d=0) + seg("-inf", 1), probe__out='{"streams": [{"codec_type": "audio"}]}')  # fmt: skip
    add("NaN probability", engine__out=info(p="nan") + seg(1, 2))
    add("huge number in a segment", engine__out=info() + seg(int("9" * 400), 2))
    add("arrow in the text", engine__out=info() + seg(0, 1, "a --> b -->"))
    add("odd language values", engine__out=info(language=12) + seg(0, 1))  # type: ignore[arg-type]
    add("text as a number", engine__out=info() + seg(0, 1, 1.5))
    add("threads as text", config={"threads": " 2 "})
    add("threads as a float", config={"threads": 2.9})
    add("threads bad", config={"threads": "two"})
    add("threads bad, missing evidence", {"media_sha256": "0" * 64}, config={"threads": "two"})
    add("beam_size as bool", config={"beam_size": True})
    add("compute_type as a number", config={"compute_type": 8})
    add("vad off", config={"vad": False})
    add("vad 'on'", config={"vad": " On "})
    add("vad 'no'", config={"vad": "no"})
    add("vad 0", config={"vad": 0})
    add("vad 1.5", config={"vad": 1.5})
    add("vad None", config={"vad": None})
    add("vad list", config={"vad": []})
    for _ in range(25 * k):
        n = rng.randint(0, 8)
        t = 0.0
        out = info(rng.choice(["en", "ru", "ar"]), round(rng.random(), 4), rng.choice([9.879, 0, 60.5, 3600]))
        for _ in range(n):
            start = t + round(rng.uniform(0, 3), rng.randint(0, 3))
            t = start + round(rng.uniform(0, 8), rng.randint(0, 3))
            text = rng.choice(["hello there", "  spaced  out ", " ", "a --> b", "привет", "x"])
            out += seg(start, t, text, round(-rng.random(), 4), round(rng.random(), 4))
            if rng.random() < 0.1:
                out += "noise\n"
        inp: dict[str, Any] = {}
        if rng.random() < 0.4:
            inp["language"] = rng.choice(["en", "ru", "yue"])
        if rng.random() < 0.4:
            inp["task"] = rng.choice(["transcribe", "translate"])
        duration = rng.choice(['"9.879"', '"60"', '""', '"3600"', "0"])
        add(
            "random",
            inp,
            evidence=rng.choice(["audio/ogg", "video/mp4", "audio/mpeg"]),
            engine__out=out,
            probe__out=f'{{"streams": [{{"codec_type": "audio"}}], "format": {{"duration": {duration}}}}}',
            ffmpeg__out="".join(
                f"out_time_us={rng.randint(0, 61_000_000)}\n" for _ in range(rng.randint(0, 10))
            ),
        )
    return cases


def write_case_dir(case_dir: Path, spec: dict[str, Any]) -> None:
    """The fake tools' directory for one run (the Rust test writes the same)."""
    case_dir.mkdir(parents=True)
    for tool in ("ffprobe", "ffmpeg", "heimdall-transcribe"):
        (case_dir / tool).write_text(FAKE_TOOL)
        (case_dir / tool).chmod(0o755)

    def put(name: str, text: str) -> None:
        (case_dir / name).write_bytes(text.encode())

    put("version.out", spec["version"]["out"])
    put("version.code", str(spec["version"]["code"]))
    for part in ("probe", "ffmpeg", "engine"):
        for field in ("out", "err", "code"):
            put(f"{part}.{field}", str(spec[part][field]))
    if spec["ffmpeg"]["wav"]:
        put("ffmpeg.wav", "RIFF fake wav\n")


def normalise(text: str, root: Path) -> str:
    return text.replace(str(root.resolve()), "@ROOT@").replace(str(root), "@ROOT@")


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        case_dir = root / "case"
        write_case_dir(case_dir, case["tools"])

        def sub(v: Any) -> Any:
            return (
                v.replace("@CASE@", str(case_dir)).replace("@ROOT@", str(root)) if isinstance(v, str) else v
            )

        config = {k: sub(v) for k, v in case["config"].items()}
        for tool in ("ffmpeg", "ffprobe"):
            if config[f"{tool}_bin"] == tool:
                config[f"{tool}_bin"] = str(case_dir / tool)
        model = root / "models" / "small"
        model.mkdir(parents=True)
        if case["model_bin"] == "@DIR@":
            (model / "model.bin").mkdir()
        elif case["model_bin"] is not None:
            (model / "model.bin").write_text(case["model_bin"])
        engine = sub(case["engine"])
        media = root / "media.bin"
        media.write_bytes(MEDIA)
        # The version and the model digest are kept per worker process; each run is its own here.
        MediaTranscribe._version = None
        MediaTranscribe._model_sha256 = {}
        original_argv, original_version = engine_argv, adapter_module.tool_version

        def fake_argv(python: str, script: str, *args: Any, **kw: Any) -> list[str]:
            return [engine, *original_argv(python, script, *args, **kw)[3:]]

        async def fake_version(argv: list[str], **kw: Any) -> str:
            assert argv[1:3] == ["-I", adapter_module.ENGINE]
            return await original_version([engine, *argv[3:]], **kw)

        adapter_module.engine_argv = fake_argv  # type: ignore[assignment]
        adapter_module.tool_version = fake_version  # type: ignore[assignment]
        ctx = FakeContext(ADAPTER, scratch=root / "scratch", config=config)
        if case["evidence"] is not None:
            ctx.add_evidence(media, mime=case["evidence"])
        if case["cancelled"]:
            ctx.cancelled.set()
        out: dict[str, Any] = dict(case)
        out["summary"] = None
        out["error"] = None
        try:
            inp = TranscribeInput.model_validate(case["input"])
            summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
            out["summary"] = summary.model_dump(mode="json")
        except AdapterError as e:
            out["error"] = {"class": type(e).__name__, "message": normalise(str(e), root), "crash": False}
        except Exception as e:  # what the reference doesn't catch is recorded
            out["error"] = {"class": type(e).__name__, "message": None, "crash": True}
        finally:
            adapter_module.engine_argv = original_argv
            adapter_module.tool_version = original_version
        out["results"] = [clean(r.model_dump(mode="json")) for r in ctx.results]
        out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
        out["captures"] = [
            {
                "sha256": c["sha256"],
                "mime": c.get("mime"),
                "derived_from": c.get("derived_from"),
                "original_name": c.get("original_name"),
                "transform": clean(c.get("transform")),
                "text": ctx.blobs[c["sha256"]].decode(),
            }
            for c in ctx.captures
        ]
        calls = case_dir / "calls.log"
        out["calls"] = normalise(calls.read_text(), root).splitlines() if calls.exists() else []
        env = case_dir / "engine.env"
        out["engine_env"] = normalise(env.read_text(), root).splitlines() if env.exists() else None
        return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    parse = parse_fixture(rng, k)
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": TranscribeInput.model_json_schema(), "cases": inputs}),
        "parse.json": dump(parse),
        "runs.json": dump(runs),
        "fake_tool.sh": FAKE_TOOL,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    if shutil.which("sh") is None:
        sys.stderr.write("the fake tools need /bin/sh\n")
        return 1
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale media_transcribe fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
