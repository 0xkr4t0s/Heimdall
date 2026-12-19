"""Parity fixtures for the `heimdall-adapter-media-keyframes` crate (card A9, ADR-0043), written by
the Python reference adapter `heimdall/adapters/media_keyframes/` run on its own test kit
(`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-media-keyframes/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_keyframes_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

The runs don't use the real ffmpeg, whose output changes between versions: `ffmpeg_bin` and
`ffprobe_bin` point at `fake_tool.sh` (written beside the fixtures), which replays what a case
directory holds (version line, ffprobe answer, ffmpeg's progress lines, frame log, frames, stderr
and exit code). The frames it copies are the JPEGs in `tests/fixtures/frames/`, cut once from the
reference's scene-cut video with real ffmpeg:

    for t in 0 7 15 17 19 22 30 40 45 50 58; do ffmpeg -v error -ss $t \
      -i backend/heimdall/adapters/media_keyframes/fixtures/2026-10-04_four_scenes.mp4 \
      -frames:v 1 -q:v 2 frames/t$(printf %02d $t).jpg; done
    ffmpeg -v error -f lavfi -i "testsrc=size=64x48:rate=1" -frames:v 1 frames/small.png
    printf 'not an image\\n' > frames/broken.jpg

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `MEDIA_KEYFRAMES_PARITY_DIR`
at DIR to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `KeyframesInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: the pure functions (`parse_frame_log`, `out_time_s`, `select_expr`, `extract_argv`,
  `probe_argv`, `reason`, `keep_distinct`) on made-up arguments; a `ValueError` is recorded as such.
- `runs.json`: runs of the adapter on `FakeContext` against the fake tools: results, progress
  calls, captures (digest, mime, parent, name, transform) and the summary, the typed error, or the
  class of an exception the reference doesn't catch (`crash`).
- `fake_tool.sh`: the fake ffmpeg and ffprobe.
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import random
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.media_keyframes import ADAPTER
from heimdall.adapters.media_keyframes.adapter import KeyframesInput, MediaKeyframes
from heimdall.adapters.media_keyframes.parse import (
    Selected,
    extract_argv,
    keep_distinct,
    out_time_s,
    parse_frame_log,
    probe_argv,
    reason,
    select_expr,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-media-keyframes" / "tests" / "fixtures"
FRAMES = OUT / "frames"
VIDEO = b"not really a video, the fake tools never read it\n"
VIDEO_SHA = hashlib.sha256(VIDEO).hexdigest()

FAKE_TOOL = r"""#!/bin/sh
# Fake ffmpeg and ffprobe for the media_keyframes parity runs: replays what its directory holds.
D=$(dirname "$0")
if [ "$1" = "-version" ]; then cat "$D/version.out"; exit "$(cat "$D/version.code")"; fi
if [ "$(basename "$0")" = "ffprobe" ]; then
  cat "$D/probe.out"; cat "$D/probe.err" >&2; exit "$(cat "$D/probe.code")"
fi
vf=""; last=""
for a in "$@"; do last=$a; case $a in select=*) vf=$a;; esac; done
log=${vf##*:file=}
out=${last%/*}
if [ -f "$D/ffmpeg.log" ]; then cp "$D/ffmpeg.log" "$log"; fi
n=0
while IFS= read -r f; do
  n=$((n+1)); cp "$D/frames/$f" "$(printf '%s/frame_%06d.jpg' "$out" "$n")"
done < "$D/ffmpeg.frames"
cat "$D/ffmpeg.out"; cat "$D/ffmpeg.err" >&2; exit "$(cat "$D/ffmpeg.code")"
"""


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

SHAS = [
    VIDEO_SHA,
    "0" * 64,
    "a" * 64,
    "A" * 64,
    "0" * 63,
    "0" * 65,
    "g" * 64,
    "0" * 64 + "\n",
    " " + "0" * 63,
    "",
    "\u0660" * 64,
    1,
    None,
    True,
    [],
    {},
]
FLOATS = [
    0,
    0.0,
    -0.0,
    1e-9,
    0.3,
    0.5,
    1,
    1.0,
    0.999999,
    2,
    5,
    600,
    600.0,
    600.0001,
    -1,
    "2",
    " 3 ",
    "0.5",
    "1e1",
    "1_0",
    "nan",
    "inf",
    "-inf",
    "abc",
    "",
    True,
    False,
    [],
    {},
    2**63 - 1,
]
INTS = [
    0,
    1,
    6,
    32,
    33,
    -1,
    6.0,
    6.5,
    -0.0,
    "6",
    " 6 ",
    "6.0",
    "6.5",
    "1_0",
    "abc",
    "",
    True,
    False,
    [],
    {},
    1e3,
    2**63 - 1,
    -(2**63),
]
FIELDS: dict[str, list[Any]] = {
    "video_sha256": SHAS,
    "interval_s": [*FLOATS, None],
    "scene_threshold": [*FLOATS, None],
    "max_distance": [*INTS, None],
}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "x", 1, True, {}, {"video_sha256": VIDEO_SHA, "extra": 1}]
    for name, values in FIELDS.items():
        for value in values:
            cases.append({"video_sha256": VIDEO_SHA, name: value})
    for _ in range(300 * k):
        raw: dict[str, Any] = {}
        for name, values in FIELDS.items():
            if rng.random() < 0.8:
                raw[name] = rng.choice(values)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = KeyframesInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- pure parts ----------

FRAME_LINES = [
    "frame:0    pts:0       pts_time:0",
    "frame:1    pts:20480   pts_time:2",
    "frame:12   pts:-512    pts_time:-0.04",
    "  frame:3 pts:3 pts_time:3.5  ",
    "frame:4\tpts:4\tpts_time:4.25",
    "frame:5 pts:5 pts_time:5.",
    "frame:6 pts:6 pts_time:.5",
    "frame:7 pts:7 pts_time:\u0661\u0662.5",
    "frame:8 pts:8 pts_time:1e3",
    "frame:9 pts:9 pts_time:N/A",
    "frame:10 pts:NOPTS pts_time:1",
    "frame:x pts:1 pts_time:1",
    "frame:11pts:1 pts_time:1",
    "frame: 13 pts: 13 pts_time: 13",
    "\x1cframe:14 pts:14 pts_time:14\x1f",
    "\u3000frame:15\u3000pts:15\u3000pts_time:15",
    "frame:16 pts:16 pts_time:16 extra",
    "Frame:17 pts:17 pts_time:17",
]
BAD_FRAME_LINES = [
    "frame:20 pts:20 pts_time:-",
    "frame:21 pts:21 pts_time:.",
    "frame:22 pts:22 pts_time:1.2.3",
    "frame:23 pts:23 pts_time:1-2",
]
SCORE_LINES = [
    "lavfi.scene_score=0.000000",
    "lavfi.scene_score=0.755811",
    "lavfi.scene_score=1.000000",
    "lavfi.scene_score=0.3",
    "lavfi.scene_score=.5",
    "lavfi.scene_score=-0.5",
    "lavfi.scene_score=",
    "lavfi.scene_score=\u0660.\u0669",
    "  lavfi.scene_score=0.42  ",
    "lavfi_scene_score=0.9",
    "lavfi.scene_score=0.9 trailing",
]
BAD_SCORE_LINES = ["lavfi.scene_score=1.2.3", "lavfi.scene_score=."]
OTHER_LINES = ["", "   ", "noise", "out_time_us=1", "lavfi.other=1", "frame=10 fps=0.0"]
SEPARATORS = ["\n", "\r\n", "\r", "\x0b", "\x1e", "\u2028", "\x85"]


def frame_log_cases(rng: random.Random, k: int) -> list[str]:
    real = ROOT / "backend/heimdall/adapters/media_keyframes/fixtures/2026-10-04_four_scenes_frames.log"
    texts = [real.read_text(), "", "\n", "lavfi.scene_score=0.5\nframe:0 pts:0 pts_time:0\n"]
    texts += [line for line in FRAME_LINES + BAD_FRAME_LINES + SCORE_LINES]
    texts += ["lavfi.scene_score=1.2.3\nframe:0 pts:0 pts_time:0"]  # a bad score before any frame
    for _ in range(60 * k):
        lines = []
        for _ in range(rng.randint(0, 12)):
            pool = rng.choice([FRAME_LINES, SCORE_LINES, OTHER_LINES, FRAME_LINES, SCORE_LINES])
            if rng.random() < 0.03:
                pool = rng.choice([BAD_FRAME_LINES, BAD_SCORE_LINES])
            lines.append(rng.choice(pool))
        text = ""
        for line in lines:
            text += line + rng.choice(SEPARATORS if rng.random() < 0.3 else ["\n"])
        texts.append(text)
    return texts


def parse_log(text: str) -> dict[str, Any]:
    try:
        frames = parse_frame_log(text)
    except ValueError as e:
        return {"text": text, "frames": None, "error": str(e)}
    return {
        "text": text,
        "frames": [[f.index, f.timestamp_s, f.scene_score] for f in frames],
        "error": None,
    }


OUT_TIME_LINES = [
    "out_time_us=15000000",
    "out_time_us=0",
    "out_time_us=1",
    "out_time_us=123456789",
    "out_time_us=-5",
    "out_time_us=N/A",
    "out_time_us=",
    " out_time_us=5",
    "out_time_us=5 trailing",
    "out_time_us=\u0661\u0660\u0660",
    "out_time_ms=15000000",
    "frame=10",
    "progress=end",
    "",
    "out_time_us=9007199254740993",
]


def float_values(rng: random.Random, k: int) -> list[float]:
    values = [0.0, 1e-9, 0.1, 0.3, 0.30000000000000004, 1 / 3, 0.5, 1.0, 2.0, 2.5, 5.0, 10.0, 59.99]
    values += [100.0, 123456.0, 1234567.0, 600.0, 1e-5, 0.0001, 0.00012345678, 12345.678, 1e16]
    values += [rng.uniform(0, 600) for _ in range(20 * k)] + [rng.uniform(0, 1) for _ in range(20 * k)]
    return values


def hash_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases = [
        {
            "hashes": [
                "0000000000000000",
                "0000000000000003",
                "ffffffffffffffff",
                "000000000000003f",
                "0000000000000001",
            ],
            "max_distance": 6,
        },
        {"hashes": [], "max_distance": 6},
        {"hashes": ["0123456789abcdef"], "max_distance": 0},
        {"hashes": ["0000000000000000", "0000000000000000"], "max_distance": 0},
        {"hashes": ["0000000000000000", "0000000000000000"], "max_distance": -1},
        {"hashes": ["0000000000000000", "ffffffffffffffff"], "max_distance": 64},
        {"hashes": ["0000000000000000", "ffffffffffffffff"], "max_distance": 63},
    ]
    for _ in range(40 * k):
        base = rng.getrandbits(64)
        hashes = []
        for _ in range(rng.randint(0, 15)):
            h = base
            for _ in range(rng.randint(0, 12)):
                h ^= 1 << rng.randrange(64)
            if rng.random() < 0.2:
                h = rng.getrandbits(64)
            hashes.append(f"{h:016x}")
        cases.append({"hashes": hashes, "max_distance": rng.randint(-2, 40)})
    return [{**c, "kept": keep_distinct(c["hashes"], c["max_distance"])} for c in cases]


def parse_fixture(rng: random.Random, k: int) -> dict[str, Any]:
    floats = float_values(rng, k)
    selects = []
    for _ in range(60 * k):
        a, b = rng.choice(floats), rng.choice(floats)
        selects.append({"interval_s": a, "scene_threshold": b, "expr": select_expr(a, b)})
    argvs = []
    for _ in range(10 * k):
        a, b, q = rng.choice(floats), rng.choice(floats), rng.randint(-3, 40)
        names = ["ffmpeg", "/usr/bin/ffmpeg", "my ffmpeg", "f\u00e9", "/x/v.mp4", "/scratch/frames"]
        args = [rng.choice(names) for _ in range(4)]
        argvs.append(
            {
                "args": args,
                "interval_s": a,
                "scene_threshold": b,
                "quality": q,
                "extract": extract_argv(*args, interval_s=a, scene_threshold=b, quality=q),
                "probe": probe_argv(args[0], args[1]),
            }
        )
    reasons = []
    for index in (1, 2, 3, 50):
        for score in (None, 0.0, 0.3, 0.30000000000000004, 0.29999, 0.9, 1.0):
            for threshold in (0.3, 0.0, 0.9, 1.0):
                frame = Selected(index, 1.0, score)
                reasons.append(
                    {
                        "index": index,
                        "scene_score": score,
                        "threshold": threshold,
                        "reason": reason(frame, threshold),
                    }
                )
    return {
        "frame_logs": [parse_log(t) for t in frame_log_cases(rng, k)],
        "out_time": [{"line": line, "seconds": out_time_s(line)} for line in OUT_TIME_LINES],
        "select_expr": selects,
        "argv": argvs,
        "reason": reasons,
        "keep_distinct": hash_cases(rng, k),
    }


# ---------- runs ----------

DEFAULTS: dict[str, Any] = dict(ADAPTER.meta.config)
REAL_LOG = (
    "frame:0 pts:0 pts_time:0\nlavfi.scene_score=0.000000\n"
    "frame:1 pts:1 pts_time:7\nlavfi.scene_score=0.000000\n"
    "frame:2 pts:2 pts_time:15\nlavfi.scene_score=0.755811\n"
    "frame:3 pts:3 pts_time:17\nlavfi.scene_score=0.003273\n"
    "frame:4 pts:4 pts_time:19\nlavfi.scene_score=0.001088\n"
    "frame:5 pts:5 pts_time:22\nlavfi.scene_score=0.001956\n"
    "frame:6 pts:6 pts_time:30\nlavfi.scene_score=0.912000\n"
    "frame:7 pts:7 pts_time:40\nlavfi.scene_score=0.000000\n"
    "frame:8 pts:8 pts_time:45\nlavfi.scene_score=0.800000\n"
    "frame:9 pts:9 pts_time:50\nlavfi.scene_score=0.010000\n"
    "frame:10 pts:10 pts_time:58\nlavfi.scene_score=0.020000\n"
)
REAL_FRAMES = [
    "t00.jpg",
    "t07.jpg",
    "t15.jpg",
    "t17.jpg",
    "t19.jpg",
    "t22.jpg",
    "t30.jpg",
    "t40.jpg",
    "t45.jpg",
    "t50.jpg",
    "t58.jpg",
]
VERSION_LINE = "ffmpeg version 6.1.1-3ubuntu5 Copyright (c) 2000-2023 the FFmpeg developers\n"
PROBE_OK = (
    '{"streams": [{"codec_name": "h264", "width": 320, "height": 180}], "format": {"duration": "60.000000"}}'
)
PROGRESS = "".join(f"frame={i}\nout_time_us={i * 3_000_000}\nprogress=continue\n" for i in range(1, 21))
PROGRESS += "out_time_us=60000000\nprogress=end\n"


def tools(**kw: Any) -> dict[str, Any]:
    spec: dict[str, Any] = {
        "version": {"out": VERSION_LINE, "code": 0},
        "probe": {"out": PROBE_OK + "\n", "err": "", "code": 0},
        "ffmpeg": {"out": PROGRESS, "err": "", "code": 0, "log": REAL_LOG, "frames": REAL_FRAMES},
    }
    for key, value in kw.items():
        part, _, field = key.partition("__")
        spec[part][field] = value
    return spec


def log_of(stamps: list[tuple[float | str, float | str | None]]) -> str:
    text = ""
    for i, (t, s) in enumerate(stamps):
        text += f"frame:{i} pts:{i} pts_time:{t}\n"
        if s is not None:
            text += f"lavfi.scene_score={s}\n"
    return text


PROBES = [
    PROBE_OK,
    '{"streams": [{"codec_name": "h264"}], "format": {}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": ""}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "0"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "0.0"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": 0}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": 30}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": 30.5}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": true}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": " 12.5 "}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "NaN"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "inf"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "-60"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": NaN}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": Infinity}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "1e1"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": "N/A"}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": [1]}}',
    '{"streams": [{"codec_name": "h264"}], "format": {"duration": []}}',
    '{"streams": [{"codec_name": "h264"}], "format": null}',
    '{"streams": [{"codec_name": "h264"}], "format": "x"}',
    '{"streams": [{"codec_name": "h264"}]}',
    '{"streams": [], "format": {"duration": "60"}}',
    '{"streams": {}, "format": {"duration": "60"}}',
    '{"streams": 0}',
    '{"streams": "x", "format": {"duration": "2"}}',
    '{"streams": null}',
    "{}",
    "[]",
    "[1]",
    '"x"',
    "1",
    "null",
    "",
    "not json",
    '{"streams": [1], "format": {"duration": "60"}} trailing',
    '{"streams": [1], "streams": [], "format": {"duration": "60"}}',
    "\ufeff{}",
    '  {"streams": [1], "format": {"duration": "60"}}  ',
]


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        name: str,
        inp: dict[str, Any] | None = None,
        config: dict[str, Any] | None = None,
        evidence: str | None = "video/mp4",
        cancelled: bool = False,
        **tool_kw: Any,
    ) -> None:
        cases.append(
            {
                "name": name,
                "input": {"video_sha256": VIDEO_SHA, **(inp or {})},
                "config": {**DEFAULTS, **(config or {})},
                "evidence": evidence,
                "cancelled": cancelled,
                "tools": tools(**tool_kw),
            }
        )

    add("the four scenes")
    add("interval and threshold from the input", {"interval_s": 5, "scene_threshold": 0.5, "max_distance": 0})
    add("max_distance 32 keeps one", {"max_distance": 32})
    add("missing evidence", {"video_sha256": "0" * 64})
    add("not a video", evidence="text/plain")
    add("video with parameters", evidence="video/mp4; codecs=avc1")
    add("cancelled before the tools", cancelled=True)
    add("ffmpeg not installed", config={"ffmpeg_bin": "@CASE@/nope"})
    add("ffprobe not installed", config={"ffprobe_bin": "@CASE@/nope"})
    add("version exits non-zero", version__code=1)
    add("version prints nothing", version__out="")
    add("version with two words", version__out="ffmpeg custom\n")
    add("version with unicode spaces", version__out="\u3000ffmpeg\u2003version\u00a07.0\x1cbuild\n")
    add("ffprobe fails", probe__code=1, probe__err="  x.mp4: Invalid data found when processing input\n")
    add("ffprobe fails long", probe__code=1, probe__err="e" * 300 + " \u00e9" * 150 + "\n\n")
    add("ffprobe signal-like code", probe__code=255, probe__err="")
    for probe in PROBES:
        add(f"probe {probe!r}", probe__out=probe + "\n")
    add(
        "probe on many lines",
        probe__out="\n".join(["{"] + [' "x": 1,'] * 80 + [' "streams": [1]', "}"]) + "\n",
    )
    add("ffmpeg fails", ffmpeg__code=1, ffmpeg__err="Error opening input\n" + "\u00e9" * 400)
    add("ffmpeg fails without stderr", ffmpeg__code=69)
    add("no frame log", ffmpeg__log=None)
    add("empty frame log", ffmpeg__log="")
    add("bad timestamp in the log", ffmpeg__log="frame:0 pts:0 pts_time:1.2.3\n")
    add("frame log names more frames than were written", ffmpeg__frames=REAL_FRAMES[:3])
    add("a frame that isn't an image", ffmpeg__frames=["t00.jpg", "broken.jpg", *REAL_FRAMES[2:]])
    add("a PNG frame", ffmpeg__frames=["small.png", *REAL_FRAMES[1:]])
    add("no progress lines", ffmpeg__out="")
    add(
        "odd progress lines",
        ffmpeg__out="out_time_us=1\nout_time_us=999999999\nout_time_us=N/A\n"
        "out_time_us=\u0663\u0660\u0660\u0660\u0660\u0660\u0660\nout_time_us=59000000",
    )
    add("negative duration", probe__out='{"streams": [1], "format": {"duration": "-60"}}')
    add("infinite duration", probe__out='{"streams": [1], "format": {"duration": "inf"}}')
    add("NaN duration", probe__out='{"streams": [1], "format": {"duration": "nan"}}')
    add(
        "half-second progress",
        probe__out='{"streams": [1], "format": {"duration": "1"}}',
        ffmpeg__out="".join(f"out_time_us={i * 25_000}\n" for i in range(50)),
    )
    add("max_frames 2", config={"max_frames": 2})
    add("max_frames as text", config={"max_frames": "3"})
    add("max_frames as a float", config={"max_frames": 2.7})
    add("max_frames 0", config={"max_frames": 0})
    add("max_frames -1", config={"max_frames": -1})
    add("max_frames -100", config={"max_frames": -100})
    add("max_frames bad text", config={"max_frames": "2.0"})
    add("interval from text config", config={"interval_s": "5"})
    add("interval bad config", config={"interval_s": "abc"})
    add("interval bad config, given in input", {"interval_s": 3}, config={"interval_s": "abc"})
    add("threshold from config", config={"scene_threshold": 0.8})
    add("threshold 0 from config", config={"scene_threshold": 0})
    add("max_distance from text config", config={"max_distance": " 10 "})
    add("max_distance negative config", config={"max_distance": -1})
    add("max_distance float config", config={"max_distance": 6.9})
    add("max_distance bool config", config={"max_distance": True})
    add("max_distance None config", config={"max_distance": None})
    add("quality text", config={"jpeg_quality": "5"})
    add("quality float", config={"jpeg_quality": 3.9})
    add("quality bad", config={"jpeg_quality": "high"})
    add(
        "frames at odd timestamps",
        ffmpeg__log=log_of(
            [
                (-0.04, 0),
                (".5", None),
                ("123456.789", "0.5"),
                ("1.", "0.3"),
                ("1e3", None),
                ("\u0661\u0662", "0.30001"),
                ("0.0005", "1"),
                ("2.0005", ".9"),
                ("99999999", "0"),
                ("0.1", "0.2"),
                ("7", "0.31"),
            ]
        ),
    )
    add("scores without frames", ffmpeg__log="lavfi.scene_score=0.9\nlavfi.scene_score=x\n" + REAL_LOG)
    add("separators in the log", ffmpeg__log=REAL_LOG.replace("\n", "\r\n", 5).replace("\n", "\u2028", 3))
    for _ in range(25 * k):
        n = rng.randint(1, 11)
        frames = (
            rng.sample(REAL_FRAMES, n) if rng.random() < 0.8 else [rng.choice(REAL_FRAMES) for _ in range(n)]
        )
        stamps = sorted(round(rng.uniform(0, 60), rng.randint(0, 6)) for _ in range(n))
        log = log_of([(t, rng.choice([None, f"{rng.random():.6f}", "0.000000"])) for t in stamps])
        inp: dict[str, Any] = {}
        if rng.random() < 0.5:
            inp["interval_s"] = rng.choice([1, 2.5, 10, 600])
        if rng.random() < 0.5:
            inp["scene_threshold"] = rng.choice([0.1, 0.3, 0.5, 0.99])
        if rng.random() < 0.6:
            inp["max_distance"] = rng.randint(0, 32)
        config = {"max_frames": rng.randint(-3, 12)} if rng.random() < 0.3 else None
        duration = rng.choice(["60.000000", "30", "", "7.5"])
        add(
            "random",
            inp,
            config,
            ffmpeg__log=log,
            ffmpeg__frames=frames,
            probe__out=f'{{"streams": [1], "format": {{"duration": "{duration}"}}}}',
            ffmpeg__out="".join(
                f"out_time_us={rng.randint(0, 61_000_000)}\n" for _ in range(rng.randint(0, 30))
            ),
        )
    return cases


def write_case_dir(case_dir: Path, spec: dict[str, Any]) -> None:
    """The fake tools' directory for one run (the Rust test writes the same)."""
    case_dir.mkdir(parents=True)
    for tool in ("ffmpeg", "ffprobe"):
        (case_dir / tool).write_text(FAKE_TOOL)
        (case_dir / tool).chmod(0o755)
    (case_dir / "frames").symlink_to(FRAMES)

    def put(name: str, text: str) -> None:
        (case_dir / name).write_bytes(text.encode())

    put("version.out", spec["version"]["out"])
    put("version.code", str(spec["version"]["code"]))
    for field in ("out", "err", "code"):
        put(f"probe.{field}", str(spec["probe"][field]))
        put(f"ffmpeg.{field}", str(spec["ffmpeg"][field]))
    if spec["ffmpeg"]["log"] is not None:
        put("ffmpeg.log", spec["ffmpeg"]["log"])
    put("ffmpeg.frames", "".join(f + "\n" for f in spec["ffmpeg"]["frames"]))


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        case_dir = root / "case"
        write_case_dir(case_dir, case["tools"])
        config = {
            k: v.replace("@CASE@", str(case_dir)) if isinstance(v, str) else v
            for k, v in case["config"].items()
        }
        if config["ffmpeg_bin"] == "ffmpeg":
            config["ffmpeg_bin"] = str(case_dir / "ffmpeg")
        if config["ffprobe_bin"] == "ffprobe":
            config["ffprobe_bin"] = str(case_dir / "ffprobe")
        video = root / "video.mp4"
        video.write_bytes(VIDEO)
        MediaKeyframes._version = None  # the version is kept per worker process; each run is its own here
        ctx = FakeContext(ADAPTER, scratch=root / "scratch", config=config)
        if case["evidence"] is not None:
            ctx.add_evidence(video, mime=case["evidence"])
        if case["cancelled"]:
            ctx.cancelled.set()
        out: dict[str, Any] = dict(case)
        out["summary"] = None
        out["error"] = None
        try:
            inp = KeyframesInput.model_validate(case["input"])
            summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
            out["summary"] = summary.model_dump(mode="json")
        except AdapterError as e:
            out["error"] = {
                "class": type(e).__name__,
                "message": str(e).replace(str(case_dir), "@CASE@"),
                "crash": False,
            }
        except Exception as e:  # what the reference doesn't catch is recorded
            out["error"] = {"class": type(e).__name__, "message": None, "crash": True}
        out["results"] = [r.model_dump(mode="json") for r in ctx.results]
        out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
        out["captures"] = [
            {
                "sha256": c["sha256"],
                "mime": c.get("mime"),
                "derived_from": c.get("derived_from"),
                "original_name": c.get("original_name"),
                "transform": c.get("transform"),
            }
            for c in ctx.captures
        ]
        return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    parse = parse_fixture(rng, k)
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": KeyframesInput.model_json_schema(), "cases": inputs}),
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
            sys.stderr.write(f"stale media_keyframes fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
