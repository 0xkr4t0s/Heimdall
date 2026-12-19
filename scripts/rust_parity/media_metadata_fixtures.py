"""Parity fixtures for the `heimdall-adapter-media-metadata` crate (card A7, ADR-0043), written by the
Python reference adapter `heimdall/adapters/media_metadata/`.

The Rust tests in `adapters/heimdall-adapter-media-metadata/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_metadata_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic). The runs start
`/bin/sh` scripts that stand in for ExifTool and ffprobe, so neither tool is needed.

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `MEDIA_METADATA_PARITY_DIR` at
DIR to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `MetadataInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `pure.json`: `parse_datetime(raw, offset)` and `parse_iso6709(text)` on made-up text.
- `docs.json`: tool output (the recorded fixtures, made-up ExifTool and ffprobe JSON, and mutations)
  with what the adapter makes of it: whether `json.loads` reads it, the cleaned document as the
  evidence item's text, `highlights` and `_dimensions`, or the exception they raise.
- `runs.json`: runs of the adapter on `FakeContext` with shell scripts in the place of the tools
  (their version line, stdout, stderr and exit code given): the arguments each tool got, results,
  progress, captures, and the summary, the error or the exception.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import math
import random
import sys
import tempfile
from pathlib import Path
from typing import Any

from heimdall.adapters.media_metadata import ADAPTER
from heimdall.adapters.media_metadata.adapter import MediaMetadataAdapter, MetadataInput, _dimensions
from heimdall.adapters.media_metadata.parse import (
    CREATED,
    MODIFIED,
    clean_exiftool,
    clean_ffprobe,
    highlights,
    parse_datetime,
    parse_iso6709,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError
from pydantic import ValidationError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters/heimdall-adapter-media-metadata/tests/fixtures"
REF = ROOT / "backend/heimdall/adapters/media_metadata/fixtures"
RECORDED = {
    "gps": (REF / "2026-10-10_gps.exiftool.json").read_text(),
    "phone": (REF / "2026-10-10_phone_style.exiftool.json").read_text(),
    "probe": (REF / "2026-10-10_phone_style.ffprobe.json").read_text(),
}


def dump(value: Any) -> str:
    return json.dumps(value, indent=1, ensure_ascii=True, sort_keys=False) + "\n"


def finite(value: Any) -> Any:
    """serde_json has no NaN or infinity: the Rust result writes them as null (see the README)."""
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, int) and not isinstance(value, bool) and abs(value) >= 2**1024:
        return None  # an int past the float range (serde_json writes the nearest float of others)
    if isinstance(value, list):
        return [finite(v) for v in value]
    if isinstance(value, dict):
        return {k: finite(v) for k, v in value.items()}
    return value


# ---- inputs ----


def input_cases(rng: random.Random, k: int) -> list[Any]:
    good = "0123456789abcdef" * 4
    cases: list[Any] = [
        {"media_sha256": good},
        {"media_sha256": good, "extra": 1},
        {"media_sha256": good.upper()},
        {"media_sha256": good[:-1]},
        {"media_sha256": good + "0"},
        {"media_sha256": good + "\n"},
        {"media_sha256": "\n" + good},
        {"media_sha256": " " + good},
        {"media_sha256": ""},
        {"media_sha256": None},
        {"media_sha256": 1},
        {"media_sha256": [good]},
        {"media_sha256": {"a": good}},
        {"media_sha256": True},
        {"media_sha256": 1.5},
        {},
        {"other": good},
        [],
        None,
        "x",
        1,
        [good],
    ]
    alphabet = "0123456789abcdefABCDEFg\u0660\u00e9 "
    for _ in range(60 * k):
        n = rng.choice([63, 64, 64, 64, 65, 0, 1])
        text = "".join(rng.choice("0123456789abcdef") for _ in range(n))
        if text and rng.random() < 0.5:
            i = rng.randrange(len(text))
            text = text[:i] + rng.choice(alphabet) + text[i + 1 :]
        cases.append({"media_sha256": text})
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        ok = MetadataInput.model_validate(raw)
    except ValidationError as exc:
        return {
            "raw": raw,
            "errors": [{"loc": list(e["loc"]), "msg": e["msg"]} for e in exc.errors(include_url=False)],
        }
    return {"raw": raw, "errors": [], "ok": ok.model_dump(mode="json")}


# ---- pure parsers ----

DIGITS = [
    "0123456789",
    "\u0660\u0661\u0662\u0663\u0664\u0665\u0666\u0667\u0668\u0669",
    "\uff10\uff11\uff12\uff13\uff14\uff15\uff16\uff17\uff18\uff19",
]


def random_date(rng: random.Random) -> str:
    """Dates as cameras, phones and ffprobe write them, valid and broken."""
    y = rng.choice([2026, 2024, 1999, 0, 1, 9999, 2100, 1900, 2000])
    mo = rng.choice([1, 2, 10, 12, 0, 13])
    d = rng.choice([1, 3, 28, 29, 30, 31, 0, 32])
    h = rng.choice([0, 14, 23, 24, 99])
    mi = rng.choice([0, 5, 59, 60])
    s = rng.choice([0, 6, 59, 60])
    sep = rng.choice([":", ":", "-", "/"])
    text = f"{y:04d}{sep}{mo:02d}{sep}{d:02d}"
    if rng.random() < 0.85:
        text += rng.choice([" ", "T", " ", "  ", "t"]) + f"{h:02d}:{mi:02d}"
        if rng.random() < 0.85:
            text += f":{s:02d}"
            if rng.random() < 0.4:
                text += "." + "".join(rng.choice("0123456789") for _ in range(rng.choice([1, 2, 3, 6, 7, 9])))
    if rng.random() < 0.5:
        text += rng.choice(["", " ", "\t", "\x1c"]) + rng.choice(
            ["Z", "+02:00", "-05:30", "+0200", "+23:59", "+24:00", "-00:00", "+02", "z", "+2:00", "+02:99"]
        )
    if rng.random() < 0.1:
        digits = rng.choice(DIGITS[1:])
        text = "".join(digits[int(c)] if c.isdigit() and rng.random() < 0.5 else c for c in text)
    if rng.random() < 0.1:
        text = rng.choice([" ", "\n", "\u00a0", "\x1f", "\u2028"]) + text + rng.choice(["", " ", "\n"])
    if rng.random() < 0.05:
        text = rng.choice(["yesterday", "", "0000:00:00 00:00:00", "    :  :     :  :  ", "2026", "2026:10"])
    return text


def random_offset(rng: random.Random) -> str | None:
    return rng.choice(
        [
            None,
            None,
            "+02:00",
            "-05:30",
            "Z",
            " +02:00 ",
            "",
            "+0200",
            "+24:00",
            "02:00",
            "Z ",
            "+\u0660\u0662:00",
            "x",
        ]
    )


def random_iso6709(rng: random.Random) -> str:
    def part(dd: int) -> str:
        sign = rng.choice("+-")
        whole = "".join(
            rng.choice("0123456789")
            for _ in range(rng.choice([dd, dd, dd + 2, dd + 4, dd - 1, dd + 1, dd + 3]))
        )
        frac = (
            ""
            if rng.random() < 0.3
            else "." + "".join(rng.choice("0123456789") for _ in range(rng.randint(1, 6)))
        )
        return sign + (whole or "0") + frac

    text = part(2) + part(3)
    if rng.random() < 0.5:
        text += part(3)
    if rng.random() < 0.1:
        text += "CRSWGS_84"
    if rng.random() < 0.7:
        text += "/"
    if rng.random() < 0.05:
        text = "".join(DIGITS[1][int(c)] if c.isdigit() else c for c in text)
    if rng.random() < 0.05:
        text = " " + text + "\n"
    if rng.random() < 0.05:
        text = rng.choice(["nonsense", "", "+48.8584", "48.8584+002.2945/", "+95.0+000.0/", "+48+002//"])
    return text


def pure_cases(rng: random.Random, k: int) -> dict[str, Any]:
    dates = []
    for _ in range(600 * k):
        raw, offset = random_date(rng), random_offset(rng)
        got = parse_datetime(raw, offset)
        dates.append({"raw": raw, "offset": offset, "expected": list(got) if got else None})
    isos = []
    for _ in range(400 * k):
        text = random_iso6709(rng)
        got = parse_iso6709(text)
        isos.append({"text": text, "expected": list(got) if got else None})
    return {"datetimes": dates, "iso6709": isos}


# ---- tool documents ----

GROUPS = ["IFD0", "ExifIFD", "QuickTime", "Track1", "Track2", "Keys", "XMP-xmp", "XMP-exif", "Composite",
          "IPTC", "ExifTool", "File", "UserData", "ItemList", "MakerNotes", "XMP-photoshop",
          "GPS"]  # fmt: skip
NAMES = [*CREATED, *MODIFIED, "GPSDateTime", "OffsetTimeOriginal", "OffsetTimeDigitized", "OffsetTime",
         "Make", "Model", "UniqueCameraModel", "LensModel", "LensID", "Lens", "LensInfo", "SerialNumber",
         "BodySerialNumber", "InternalSerialNumber", "CameraSerialNumber", "Software", "CreatorTool",
         "ProcessingSoftware", "HistorySoftwareAgent", "Encoder", "EncodedBy", "Warning", "Error",
         "GPSLatitude", "GPSLongitude", "GPSAltitude", "ImageSize", "FileType", "ImageWidth", "Title",
         "com.apple.quicktime.make", "com.apple.quicktime.model", "com.android.version"]  # fmt: skip
FF_TAGS = ["creation_time", "location", "com.apple.quicktime.location.ISO6709", "com.apple.quicktime.make",
           "com.apple.quicktime.model", "com.apple.quicktime.software", "com.apple.quicktime.creationdate",
           "com.android.manufacturer", "com.android.model", "com.android.version", "encoder", "handler_name",
           "major_brand", "language", "CreationDate", "ModifyDate", "Encoder", "location-eng"]  # fmt: skip


def scalar(rng: random.Random) -> Any:
    r = rng.random()
    if r < 0.25:
        return random_date(rng)
    if r < 0.32:
        return random_iso6709(rng)
    return rng.choice([
        "Canon", "", " ", "  Apple  ", "iPhone 15 Pro", "17.0.3", "Lavf60.16.100", "\u00e9t\u00e9", "a\nb",
        "320 240", "160 120", "x y", "320  240 ", "\u0663\u0662\u0660 240", "0 0", "1 2 3", "Truncated file",
        0, 1, -1, 48.85837, 2.294481, 35.2, 0.0, -0.0, 95.0, -200.5, 1e300, 10**20, 10**400, -(10**25),
        True, False,
        None, float("nan"), float("inf"), float("-inf"), 12345678901234567890, 1.5e-7, 2**63, -(2**63),
        [], ["Lightroom", "Photoshop"], [1, 2.5, None, True], [["x"]], {}, {"a": 1}, {"b": [1, {"c": "d"}]},
    ])  # fmt: skip


def random_exif(rng: random.Random) -> dict[str, Any]:
    tags: dict[str, Any] = {"SourceFile": "/srv/evidence/x"} if rng.random() < 0.8 else {}
    for _ in range(rng.randint(0, 14)):
        name = rng.choice(NAMES)
        group = rng.choice(GROUPS)
        key = f"{group}:{name}" if rng.random() < 0.95 else name
        if name in ("GPSLatitude", "GPSLongitude", "GPSAltitude") and rng.random() < 0.6:
            key = f"Composite:{name}"
            tags[key] = rng.choice(
                [48.85837, -33.8688, 0, 0.0, 91, -181.5, 35.2, True, "48.8", 10**400, float("nan"), None]
            )
        elif name == "ImageSize" and rng.random() < 0.6:
            tags["Composite:ImageSize"] = rng.choice(
                [
                    "320 240",
                    "160x120",
                    " 7 8 ",
                    "\u0663 4",
                    "\u00b2 3",
                    "1 2 3",
                    320,
                    "99999999999999999999999 1",
                ]
            )
        else:
            tags[key] = scalar(rng)
    return tags


def random_probe(rng: random.Random) -> Any:
    def tag_dict() -> Any:
        if rng.random() < 0.08:
            return rng.choice([None, [], "", 0, [1], "x", 5, {}])
        return {rng.choice(FF_TAGS): scalar(rng) for _ in range(rng.randint(0, 5))}

    doc: dict[str, Any] = {}
    if rng.random() < 0.9:
        streams: Any = []
        for i in range(rng.randint(0, 3)):
            stream: Any = {}
            if rng.random() < 0.9:
                stream["index"] = rng.choice([i, i, i, "1", 1.0, None, True])
            if rng.random() < 0.8:
                stream["codec_name"] = rng.choice(["h264", "aac", "hevc", "", None, 0, 7, ["x"]])
            if rng.random() < 0.8:
                stream["codec_type"] = rng.choice(["video", "audio", "data", "VIDEO", None])
            if rng.random() < 0.7:
                stream["width"] = rng.choice([160, 1920, True, "160", 1.5, None, 10**30])
                stream["height"] = rng.choice([120, 1080, False, "120", None])
            if rng.random() < 0.7:
                stream["tags"] = tag_dict()
            if rng.random() < 0.05:
                stream = rng.choice(["x", 1, None, [], {}])
            streams.append(stream)
        if rng.random() < 0.06:
            streams = rng.choice([{}, {"a": 1}, "abc", "", 0, 5, True, None])
        doc["streams"] = streams
    if rng.random() < 0.9:
        fmt: Any = {"filename": "/srv/evidence/x"} if rng.random() < 0.8 else {}
        if rng.random() < 0.8:
            fmt["duration"] = rng.choice(["2.000000", " 1.5 ", "abc", "1_0", "nan", "inf", "1e999",
                                          "\u0661.5", 2, 2.5, 10**400, True, None, [], {}, ""])  # fmt: skip
        if rng.random() < 0.8:
            fmt["tags"] = tag_dict()
        if rng.random() < 0.06:
            fmt = rng.choice(["x", 1, [], [1], None, 0])
        doc["format"] = fmt
    if rng.random() < 0.05:
        return rng.choice([[doc], "x", 1, None, []])
    return doc


def text_of(rng: random.Random, doc: Any) -> str:
    """JSON text as a tool prints it, sometimes with Python's extensions or broken."""
    text = json.dumps(doc, indent=rng.choice([None, 2, 4]), ensure_ascii=rng.random() < 0.5)
    r = rng.random()
    if r < 0.03:
        text = text[: rng.randrange(max(1, len(text)))]
    elif r < 0.05:
        text = text + rng.choice([" x", "]", "\n\n", "  \t"])
    elif r < 0.07 and text.startswith("{") and len(text) > 2:
        text = '{"dup": 1, ' + text[1:-1] + (", " if len(text) > 2 else "") + '"dup": 2}'
    elif r < 0.08:
        text = text.replace('"', "'", 1)
    elif r < 0.09:
        text = '["\\ud800", ' + text + "]"
    elif r < 0.10:
        text = text.replace("Canon", "Ca\\ud83d\\ude00non").replace("Apple", "Ap\\udc00ple")
    elif r < 0.11:
        text = text.replace("2026", "2" + "0" * 4301, 1)
    return text


def wrap_exif(rng: random.Random, tags: dict[str, Any]) -> Any:
    if rng.random() < 0.04:
        return rng.choice([tags, [tags, tags], [], ["x"], None])
    return [tags]


def doc_pairs(rng: random.Random, k: int) -> list[tuple[str, str | None]]:
    pairs: list[tuple[str, str | None]] = [
        (RECORDED["gps"], None),
        (RECORDED["phone"], RECORDED["probe"]),
        ("[{}]", RECORDED["probe"]),
        ('[{"SourceFile": "x"}]', None),
        ('[{"ExifTool:Warning": "Truncated file"}]', None),
        ('[{"Composite:GPSLatitude": 0, "Composite:GPSLongitude": 0, "IFD0:Make": "X"}]', None),
    ]
    base_gps = json.loads(RECORDED["gps"])
    base_phone = json.loads(RECORDED["phone"])
    base_probe = json.loads(RECORDED["probe"])
    for _ in range(300 * k):
        r = rng.random()
        if r < 0.3:
            tags = dict(rng.choice([base_gps, base_phone])[0])
            for _ in range(rng.randint(1, 4)):
                if rng.random() < 0.5 and tags:
                    key = rng.choice(list(tags))
                    tags[key] = scalar(rng)
                else:
                    tags.update(random_exif(rng))
        else:
            tags = random_exif(rng)
        exif_text = text_of(rng, wrap_exif(rng, tags))
        probe_text = None
        if rng.random() < 0.5:
            if rng.random() < 0.3:
                probe = json.loads(json.dumps(base_probe))
                if rng.random() < 0.8:
                    probe["format"]["tags"][rng.choice(FF_TAGS)] = scalar(rng)
            else:
                probe = random_probe(rng)
            probe_text = text_of(rng, probe)
        pairs.append((exif_text, probe_text))
    return pairs


def exc_name(exc: BaseException) -> str:
    return type(exc).__name__


def analyse(exif_text: str, probe_text: str | None) -> dict[str, Any]:
    """What the adapter does with the tools' stdout, after `json.loads`: as `run` does it."""
    out: dict[str, Any] = {"exiftool": exif_text, "ffprobe": probe_text}
    try:
        exif_doc = json.loads(exif_text)
    except ValueError:  # JSONDecodeError, and int()'s digit limit
        out["stop"] = "loads"
        return out
    try:
        tags = clean_exiftool(exif_doc)
    except ValueError as exc:
        out["stop"] = "clean"
        out["error"] = str(exc)
        return out
    probe = None
    if probe_text is not None:
        try:
            probe_doc = json.loads(probe_text)
        except ValueError:
            out["stop"] = "loads_ffprobe"
            return out
        try:
            probe = clean_ffprobe(probe_doc)
        except ValueError as exc:
            out["stop"] = "clean_ffprobe"
            out["error"] = str(exc)
            return out
    texts = []
    for doc in [tags] + ([probe] if probe is not None else []):
        text = json.dumps(doc, ensure_ascii=False, indent=2)
        try:
            raw = text.encode()
        except UnicodeEncodeError:
            out["stop"] = "encode"
            out["evidence"] = texts
            return out
        texts.append({"sha256": hashlib.sha256(raw).hexdigest(), "text": text})
    out["evidence"] = texts
    try:
        found = highlights(tags, probe)
        out["highlights"] = finite(found.model_dump(mode="json"))
    except Exception as exc:
        out["stop"] = "highlights"
        out["crash"] = exc_name(exc)
        return out
    try:
        width, height, duration, codecs = _dimensions(tags, probe)
        # As the result's `int` fields hold them (pydantic reads a bool as 0 or 1).
        width, height = (int(v) if isinstance(v, bool) else v for v in (width, height))
        out["dimensions"] = finite(
            {"width": width, "height": height, "duration_s": duration, "codecs": codecs}
        )
    except Exception as exc:
        out["stop"] = "dimensions"
        out["crash"] = exc_name(exc)
        return out
    out["stop"] = None
    return out


# ---- runs with scripted tools ----

SCRIPT = """#!/bin/sh
if [ "$1" = "-ver" ] || [ "$1" = "-version" ]; then
  cat '{dir}/version'
  exit {version_code}
fi
printf '%s\\n' "$@" > '{dir}/args'
cat '{dir}/stdout'
cat '{dir}/stderr' >&2
exit {code}
"""


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def plain_spec(stdout: str, version: str) -> dict[str, Any]:
    """A tool that answers its version and prints `stdout`."""
    return {
        "version": b64(version.encode()),
        "version_code": 0,
        "stdout": b64(stdout.encode("utf-8", "surrogatepass")),
        "stderr": b64(b""),
        "code": 0,
    }


def tool_spec(rng: random.Random, stdout: str, version: str) -> dict[str, Any] | None:
    r = rng.random()
    if r < 0.03:
        return None  # not installed
    spec = plain_spec(stdout, version)
    if r < 0.06:
        spec["version_code"] = rng.choice([1, 2])
    elif r < 0.12:
        spec["code"] = rng.choice([1, 2])
        spec["stderr"] = b64(
            rng.choice(
                [
                    b"Error: File format error\n",
                    b"",
                    b"x" * 300 + b"\n  ",
                    "\u00e9rr \U0001f525 ".encode() * 50,
                    b"\xff\xfe bad\n",
                ]
            )
        )
    elif r < 0.16:
        spec["stdout"] = b64(
            rng.choice([b"", b"not json\n", b"\xff\xfe[{}]", b"[{}]\r\n", b"[{\n}]   \n", b'[{"a": "\xff"}]'])
        )
        spec["code"] = rng.choice([0, 1])
        spec["stderr"] = b64(b"boom\n")
    return spec


def run_specs(rng: random.Random, k: int) -> list[dict[str, Any]]:
    specs: list[dict[str, Any]] = []
    versions_ex = ["12.76\n", " 12.76 \n", "13.10\nextra\n", "", "\n\n12.0\n"]
    versions_ff = ["ffprobe version 6.1.1-3ubuntu5 Copyright (c) 2007-2023 the FFmpeg developers\n",
                   "ffprobe\n", "ffprobe version\n", "  ffprobe   version   7.0  \n", ""]  # fmt: skip
    pairs = doc_pairs(rng, k)
    for exif_text, probe_text in pairs[:6]:
        video = probe_text is not None
        specs.append({
            "mime": "video/quicktime" if video else "image/jpeg", "media": "media", "cancelled": False,
            "exiftool": plain_spec(exif_text, versions_ex[0]),
            "ffprobe": plain_spec(probe_text or "{}", versions_ff[0]) if video else None,
        })  # fmt: skip
    for exif_text, probe_text in rng.sample(pairs, min(len(pairs), 200 * k)):
        mime = rng.choice(
            ["image/jpeg", "image/png", "video/mp4", "video/quicktime"] * 6 + ["text/plain", "imagex"]
        )
        specs.append(
            {
                "mime": mime,
                "media": "missing" if rng.random() < 0.04 else "media",
                "cancelled": rng.random() < 0.05,
                "exiftool": tool_spec(rng, exif_text, rng.choice(versions_ex)),
                "ffprobe": tool_spec(
                    rng, probe_text or text_of(rng, random_probe(rng)), rng.choice(versions_ff)
                ),
            }
        )
    return specs


def write_tool(base: Path, name: str, spec: dict[str, Any] | None) -> str:
    if spec is None:
        return str(base / f"{name}-missing")
    d = base / name
    d.mkdir(parents=True)
    for field in ("version", "stdout", "stderr"):
        (d / field).write_bytes(base64.b64decode(spec[field]))
    script = d / "tool"
    script.write_text(SCRIPT.format(dir=d, version_code=spec["version_code"], code=spec["code"]))
    script.chmod(0o755)
    return str(script)


def read_args(base: Path, name: str, media: str) -> list[str] | None:
    path = base / name / "args"
    if not path.is_file():
        return None
    return [media_mask(line, media) for line in path.read_text().split("\n")[:-1]]


def media_mask(line: str, media: str) -> str:
    return "<media>" if line == media else line


async def run_one(spec: dict[str, Any]) -> dict[str, Any]:
    MediaMetadataAdapter._versions.clear()  # pyright: ignore[reportPrivateUsage]
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        config = {"exiftool_bin": write_tool(base, "exiftool", spec["exiftool"]),
                  "ffprobe_bin": write_tool(base, "ffprobe", spec["ffprobe"])}  # fmt: skip
        ctx = FakeContext(ADAPTER, scratch=base / "scratch", config=config)
        media = base / "media.bin"
        media.write_bytes(b"pretend media")
        item = ctx.add_evidence(media, mime=spec["mime"])
        sha = item.ref.sha256 if spec["media"] == "media" else "f" * 64
        if spec["cancelled"]:
            ctx.cancelled.set()
        out: dict[str, Any] = {"spec": spec}
        try:
            summary = await ADAPTER.run(ctx, MetadataInput(media_sha256=sha))
            out["summary"] = summary.model_dump(mode="json")
        except AdapterError as exc:
            out["error"] = {"class": type(exc).__name__, "message": exc.message.replace(str(base), "<tmp>")}
        except Exception as exc:
            out["crash"] = exc_name(exc)
        out["results"] = [finite(r.model_dump(mode="json")) for r in ctx.results]
        out["progress"] = [list(p) for p in ctx.progress_calls]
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
        if not spec["cancelled"]:
            out["args"] = {name: read_args(base, name, str(media)) for name in ("exiftool", "ffprobe")}
        return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    pure = pure_cases(rng, k)
    docs = [analyse(e, p) for e, p in doc_pairs(rng, k)]
    runs = [asyncio.run(run_one(spec)) for spec in run_specs(rng, k)]
    return {
        "inputs.json": dump({"schema": MetadataInput.model_json_schema(), "cases": inputs}),
        "pure.json": dump(pure),
        "docs.json": dump(docs),
        "runs.json": dump(runs),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale media_metadata fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
