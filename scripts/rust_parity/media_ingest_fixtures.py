"""Parity fixtures for the `heimdall-adapter-media-ingest` crate (card A10, ADR-0043), written by the
Python reference adapter `heimdall/adapters/media_ingest/` and its test kit (`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-media-ingest/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_ingest_fixtures.py

The test kit imports most of the backend (`apt-get install libicu-dev pkg-config` for `pyicu`;
`python-magic` needs libmagic). The runs start `tests/fixtures/fake_ytdlp_scenario.py` as yt-dlp, so
`python3` must be on `PATH`.

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (point `MEDIA_INGEST_PARITY_DIR` at DIR to run the
Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `IngestInput.model_json_schema()`, and raw job inputs with pydantic's verdict
  (`model_dump(mode="json")`, or the errors' `loc` and `msg`).
- `parse.json`: `item_from_info` on info dicts (the recorded ones, and mutations with odd types and
  values), what `json.loads` + `scrub_info` + `canonical_json` make of raw info JSON bytes,
  `classify_error`, `no_file_error`, `parse_progress`, `pick_media_file`, `_original_name`,
  `_basename` and `_mb` on made-up arguments. An exception the reference doesn't catch is recorded
  by its type name.
- `runs_scenarios.json`: what the scripted yt-dlp does in each run (read by the fake itself).
- `runs.json`: runs of the adapter on `FakeContext` against the scripted yt-dlp and a scripted web
  (the direct-image fallback): the argv yt-dlp got (scratch and binary paths masked), results,
  progress calls, captures (the HTTP descriptor with `fetched_at` masked), log events, URLs fetched,
  and the summary, the error, or the uncaught exception's type.

Floats that are NaN or infinite in a result are written as null (the Rust result is JSON); ints
beyond 64 bits are left out of fields read as ints (the crate's README lists both).
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import json
import math
import random
import sys
import tempfile
from pathlib import Path
from typing import Any

import httpx
from pydantic import ValidationError

from heimdall.adapters.media_ingest import ADAPTER
from heimdall.adapters.media_ingest.adapter import (
    IngestInput,
    MediaIngest,
    _basename,  # pyright: ignore[reportPrivateUsage]
    _mb,  # pyright: ignore[reportPrivateUsage]
    _original_name,  # pyright: ignore[reportPrivateUsage]
)
from heimdall.adapters.media_ingest.parse import (
    Unsupported,
    classify_error,
    item_from_info,
    no_file_error,
    parse_progress,
    pick_media_file,
    scrub_info,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.canonical import canonical_json, sha256_hex
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-media-ingest"
OUT = CRATE / "tests" / "fixtures"
FAKE = OUT / "fake_ytdlp_scenario.py"
INFO_FIXTURES = ["twitter", "dailymotion", "archiveorg"]


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def info_fixture(name: str) -> dict[str, Any]:
    return json.loads((OUT / f"2026-10-03_{name}_info.json").read_text())


def error_of(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, Unsupported):
        return {"class": "Unsupported", "message": exc.message}
    if isinstance(exc, AdapterError):
        out: dict[str, Any] = {"class": exc.error_class, "message": exc.message}
        retry = getattr(exc, "retry_after", None)
        if retry is not None:
            out["retry_after"] = retry
        return out
    return {"uncaught": type(exc).__name__}


def finite(value: Any) -> Any:
    """NaN and infinities as null, as the Rust result holds them."""
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, dict):
        return {k: finite(v) for k, v in value.items()}  # pyright: ignore[reportUnknownVariableType]
    if isinstance(value, list):
        return [finite(v) for v in value]  # pyright: ignore[reportUnknownVariableType]
    return value


# ---------- inputs ----------

URLS: list[Any] = [
    "https://x.com/SpaceX/status/1732824684683784516",
    "http://example.org",
    "https://EXAMPLE.org:443/a/../b?q=1#f",
    "https://x.com/a b^c",
    "https://\u00e9x.com/\u00e9",
    "ftp://example.org/x",
    "file:///etc/passwd",
    "https://",
    "not a url",
    "",
    "http://[::1]/",
    "http://127.0.0.1:8080/x",
    "https://example.org/" + "a" * 2070,
    "https://example.org/" + "a" * 2063,
    5,
    None,
    True,
    ["https://x.com"],
    {"u": 1},
]
SHAS: list[Any] = [
    "a" * 64,
    "A" * 64,
    "a" * 63,
    "a" * 64 + "\n",
    "g" * 64,
    "",
    None,
    7,
    "0123456789abcdef" * 4,
]


def input_cases(rng: random.Random, n: int) -> list[Any]:
    cases: list[Any] = [{}, [], "x", None, 1]
    for u in URLS:
        cases.append({"url": u})
    for s in SHAS:
        cases.append({"evidence_sha256": s})
    for _ in range(n):
        raw: dict[str, Any] = {}
        if rng.random() < 0.7:
            raw["url"] = rng.choice(URLS)
        if rng.random() < 0.5:
            raw["evidence_sha256"] = rng.choice(SHAS)
        if rng.random() < 0.2:
            raw["extra"] = rng.choice([1, "x", None])
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        return {"raw": raw, "ok": IngestInput.model_validate(raw).model_dump(mode="json")}
    except ValidationError as e:
        return {"raw": raw, "errors": [{"loc": list(x["loc"]), "msg": x["msg"]} for x in e.errors()]}


# ---------- info dicts ----------

STRINGS = ["", " ", "  padded  ", "x", "\u00e9t\u00e9", "\U0001f525", "\x1cx\x1f", "a\nb", "\u3000y\u3000"]
INTS = [0, 1, -1, 1920, 2**31, -(2**63), 2**63 - 1, 2**64 - 1]
FLOATS = [0.0, -0.0, 1.5, 114.322, -2.5, 1e15, 1e19, 3.0e18, 29.97, 1e-7]
DATES = [
    "20231207",
    "20230230",
    "00010101",
    "99991231",
    "00000101",
    "2023120",
    "202312077",
    "2023-12-07",
    "\u0662\u0660\u0662\u0663\u0661\u0662\u0660\u0667",
    "1999 1231",
    "20231307",
]
TIMESTAMPS = [
    1701972573,
    1701972573.5,
    0,
    -1,
    -0.5,
    1.0000005,
    1.0000015,
    0.0000005,
    253402300799,
    253402300800,
    253402300799.9999995,
    -62135596800,
    -62135596801,
    -62135596800.5,
    1e20,
    float("nan"),
    float("inf"),
    "1701972573",
    True,
    None,
    2**70,
    1e300,
]
STR_KEYS = [
    "webpage_url",
    "original_url",
    "extractor_key",
    "extractor",
    "id",
    "title",
    "fulltitle",
    "description",
    "uploader",
    "creator",
    "uploader_id",
    "uploader_url",
    "channel_url",
    "channel",
    "channel_id",
    "vcodec",
    "acodec",
    "thumbnail",
]
INT_KEYS = ["width", "height", "view_count", "like_count", "comment_count", "repost_count"]
FLOAT_KEYS = ["duration", "fps"]


def any_value(rng: random.Random) -> Any:
    r = rng.random()
    if r < 0.3:
        return rng.choice(STRINGS)
    if r < 0.45:
        return rng.choice(INTS)
    if r < 0.6:
        return rng.choice(FLOATS)
    if r < 0.7:
        return rng.choice([True, False, None])
    if r < 0.8:
        return [rng.choice([*STRINGS, 1, None, 2.5]) for _ in range(rng.randint(0, 3))]
    if r < 0.85:
        return {"k": rng.choice(STRINGS)}
    return rng.choice(STRINGS)


def mutation(rng: random.Random, base: str | None) -> dict[str, Any]:
    """A recorded info dict (or `{}`) and changes to it: `{"base", "patch"}`, the patch as the text
    `json.dumps` writes for `{"del": [keys], "set": {key: value}}` (NaN and big ints kept exactly).
    """
    keys = list(info_fixture(base)) if base else []
    dels: list[str] = []
    sets: dict[str, Any] = {}

    def put(k: str, v: Any) -> None:
        sets[k] = v
        if k in dels:
            dels.remove(k)

    for _ in range(rng.randint(1, 8)):
        r = rng.random()
        if r < 0.15:
            k = rng.choice(keys or ["x"])
            sets.pop(k, None)
            dels.append(k)
        elif r < 0.45:
            put(rng.choice(STR_KEYS), any_value(rng))
        elif r < 0.6:
            put(
                rng.choice(INT_KEYS),
                rng.choice([*INTS, *FLOATS, True, "5", None, 2.9, -2.9, float("nan"), float("inf")]),
            )
        elif r < 0.7:
            put(
                rng.choice(FLOAT_KEYS),
                rng.choice([*INTS, *FLOATS, True, "5", None, 2**80, 10**400, float("nan")]),
            )
        elif r < 0.8:
            put("upload_date", rng.choice([*DATES, 20231207, None]))
        elif r < 0.9:
            put("timestamp", rng.choice(TIMESTAMPS))
        else:
            put("tags", rng.choice([[], ["a", 1, None, "b"], "x", [" pad "], None, [["n"]]]))
    return {"base": base, "patch": json.dumps({"del": dels, "set": sets})}


def apply(m: dict[str, Any]) -> dict[str, Any]:
    info = info_fixture(m["base"]) if m["base"] else {}
    patch = json.loads(m["patch"])
    for k in patch["del"]:
        info.pop(k, None)
    info.update(patch["set"])
    return info


DOWNLOADS = [
    {
        "media_sha256": "a" * 64,
        "mime": "video/mp4",
        "size": 1,
        "source_url": "https://example.org/v",
        "metadata_sha256": "b" * 64,
        "tool": "yt-dlp 2026.08.19",
    },
    {
        "media_sha256": "c" * 64,
        "mime": "image/JPEG",
        "size": 0,
        "source_url": "https://e.org/i",
        "metadata_sha256": None,
        "tool": None,
    },
    {
        "media_sha256": "d" * 64,
        "mime": "audio/ogg",
        "size": 9,
        "source_url": "u",
        "metadata_sha256": None,
        "tool": "t",
    },
    {
        "media_sha256": "e" * 64,
        "mime": "text/html",
        "size": 9,
        "source_url": "u",
        "metadata_sha256": None,
        "tool": None,
    },
    {
        "media_sha256": "f" * 64,
        "mime": "application/octet-stream",
        "size": 9,
        "source_url": "u",
        "metadata_sha256": None,
        "tool": None,
    },
]


def item_case(m: dict[str, Any], d: dict[str, Any]) -> dict[str, Any]:
    case: dict[str, Any] = {"info": m, "download": d}
    try:
        case["item"] = finite(item_from_info(apply(m), **d).model_dump(mode="json"))
    except Exception as e:
        case["error"] = error_of(e)
    return case


# ---------- raw info JSON ----------

RAW_TEXTS = [
    '{"b": 1, "a": [1.0, -0, 1e400, NaN, -Infinity, 123456789012345678901234567890]}',
    '{"a": 1, "a": 2, "cookies": "x", "n": {"cookies": [1], "k": [{"cookies": 2}]}}',
    '{"t": "\\ud800"}',
    '{"cookies": "\\ud800", "t": "ok"}',
    '{"t": "\\ud83d\\ude00\\u00e9\\u0001\\u001f\\"\\\\\\/"}',
    '{"t": "\\uDBFF\\uDFFF\\ud800\\u0041"}',
    "[]",
    "null",
    '"x"',
    "1",
    "{}",
    '{"a": 1}  \n',
    '{"a": 1} x',
    '{"a": 1,}',
    '{"a": [1,]}',
    '{"a": 1.}',
    '{"a": .5}',
    '{"a": 01}',
    '{"a": 1e}',
    '{"a": 1E+2, "b": 1e-400, "c": -1.5E3, "d": 2.5e+0}',
    '{"a": "\t"}',
    '{"a": "\\x"}',
    '{"a": "\\u12"}',
    '{"a" 1}',
    "{1: 2}",
    "",
    "   ",
    '{"a": tru}',
    '{"a": -}',
    '{"a": -Infinity, "b": Infinity, "c": NaN}',
    '{"a": "' + "x" * 300 + '"}',
    '{"a": ' + "9" * 5000 + "}",
    '{"a": ' + "[" * 50 + "]" * 50 + "}",
    '{"\\u00e9": 1, "e": 2, "\\ud83d\\ude00": 3, "z": 4, "Z": 5}',
    '{"a": 1.7976931348623157e308, "b": 5e-324, "c": 0.1, "d": 100000000000000000000.0, "e": 1e16}',
]
RAW_BYTES = [
    b"\xef\xbb\xbf" + b'{"a": "bom"}',
    b'{"a": "\xff"}',
    b'{"a": "\xc3\xa9"}',
    b"\xff\xfe{\x00}\x00",
    '{"a": "\u00e9\U0001f525"}'.encode("utf-16-be"),
    '{"a": "\u00e9"}'.encode("utf-16-le"),
    '{"a": 1}'.encode("utf-32"),
    '{"a": 1}'.encode("utf-32-be"),
    b"\xfe\xff\x00{\x00",
    b"\xef\xbb\xbf\xef\xbb\xbf{}",
]


def raw_case(raw: bytes) -> dict[str, Any]:
    case: dict[str, Any] = {"raw": {"b64": b64(raw)}}
    try:
        info = scrub_info(json.loads(raw))
    except Exception as e:
        case["load_error"] = type(e).__name__
        return case
    if not isinstance(info, dict):
        case["not_object"] = True
        return case
    try:
        text = canonical_json(info)
        case["canonical_sha256"] = sha256_hex(text.encode())
        if len(text) < 600:
            case["canonical"] = text
    except Exception as e:
        case["dump_error"] = type(e).__name__
    names = ["media.mp4", "media.webm", "media", "media.tar.gz"]
    case["original_names"] = [[n, _original_name(info, n)] for n in names]  # pyright: ignore[reportUnknownArgumentType]
    case["webpage_url"] = str(info.get("webpage_url") or "https://fallback.example/")  # pyright: ignore[reportUnknownArgumentType]
    return case


def raw_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    raws = [t.encode() for t in RAW_TEXTS] + RAW_BYTES
    cases = [raw_case(r) for r in raws]
    for name in INFO_FIXTURES:
        cases.append(
            {**raw_case((OUT / f"2026-10-03_{name}_info.json").read_bytes()), "raw": {"fixture": name}}
        )
    for _ in range(n):
        m = mutation(rng, "dailymotion")
        patch = json.loads(m["patch"])
        patch["set"][rng.choice(["webpage_url", "id", "extractor_key"])] = any_value(rng)
        m["patch"] = json.dumps(patch)
        cases.append(raw_case(json.dumps(apply(m), ensure_ascii=rng.random() < 0.5).encode()))
    return cases


# ---------- the other pure functions ----------

STDERR_LINES = [
    "ERROR: Unsupported URL: https://example.com/",
    "ERROR: [generic] x: Unable to download webpage: HTTP Error 429: TOO MANY REQUESTS",
    "ERROR: [youtube] id: Sign in to confirm you\u2019re not a bot.",
    "ERROR: [vimeo] 1: The web client only works when logged-in.",
    "ERROR: [x] y: HTTP Error 403: Forbidden",
    "ERROR: [x] y: HTTP Error 401",
    "ERROR: [x] y: HTTP Error 404: Not Found",
    "ERROR: [x] y: HTTP Error 410",
    "ERROR: [dailymotion] x: Not found.",
    "ERROR: File is larger than max-filesize",
    "ERROR: [x] Unable to extract title",
    "ERROR: JSONDecodeError at 1",
    "ERROR: [x] y: HTTP Error 503: Service Unavailable",
    "ERROR: Unable to connect to proxy http://u:p@h:1: refused",
    "ERROR: timed out",
    "ERROR: something odd",
    "ERROR:",
    "ERROR:    \t spaced\x1cout   ",
    "ERROR: Private video. RATE LIMIT. captcha",
    "ERROR: Geo-restricted, rate-limit",
    "ERROR: \u0130stanbul LOG IN",
    "WARNING: [youtube] something",
    "[download] 10%",
    "plain text failure",
    "Traceback (most recent call last):",
    "",
    "   ",
    "ERROR: " + "z" * 600,
    "ERROR: \U0001f525" * 3,
    "error: lower-case prefix",
    " ERROR: leading space",
]


def stderr_text(rng: random.Random) -> str:
    seps = ["\n", "\r\n", "\r", "\x0b", "\x1c", "\u2028", "\x85"]
    lines = [rng.choice(STDERR_LINES) for _ in range(rng.randint(0, 4))]
    text = ""
    for line in lines:
        text += line + rng.choice(seps)
    if rng.random() < 0.3:
        text = text.rstrip()
    return text


def classify_case(text: str) -> dict[str, Any]:
    return {"stderr": text, **error_of(classify_error(text))}


STDOUT_LINES = [
    "[download] File is larger than max-filesize (5000000000 bytes > 4294967296 bytes). Aborting.",
    "[download]   larger than max-filesize  ",
    "[info] ok",
    "",
    "x larger than max-filesize y" + "w" * 600,
]

PROGRESS = [
    "HDPROGRESS 1024 2048 NA",
    "HDPROGRESS 10 NA 4096.5",
    "HDPROGRESS NA NA NA",
    "HDPROGRESS 0 0 0",
    "HDPROGRESS 5 0 100",
    "HDPROGRESS 5 NA NA",
    "HDPROGRESS 1_000 2e3 NA",
    "HDPROGRESS -5 10 NA",
    "HDPROGRESS 5 -10 NA",
    "HDPROGRESS nan 10 NA",
    "HDPROGRESS 5 nan 7",
    "HDPROGRESS 1e30 3e30 NA",
    "HDPROGRESS 12345678901234567890 98765432109876543210 NA",
    "HDPROGRESS inf 1 1",
    "HDPROGRESS 1 1 -inf",
    "  HDPROGRESS\t1\u30002\x1c3  ",
    "HDPROGRESS 1 2",
    "HDPROGRESS 1 2 3 4",
    "hdprogress 1 2 3",
    "HDPROGRESS +3 .5 NA",
    "HDPROGRESS 3. 1e-3 NA",
    "HDPROGRESS 0x10 10 NA",
    "[download] Destination: media.mp4",
]


def progress_case(line: str) -> dict[str, Any]:
    try:
        out = parse_progress(line)
    except Exception as e:
        return {"line": line, "uncaught": type(e).__name__}
    return {
        "line": line,
        "out": None if out is None else [float(out[0]), None if out[1] is None else float(out[1])],
    }


NAMES = [
    "media.mp4",
    "media.webm",
    "media.info.json",
    "media.mp4.part",
    "media.ytdl",
    "media.temp",
    "media.tmp",
    "media.f1.mp4",
    "media.f2.m4a",
    "other.mp4",
    "media",
    "media.",
    "Media.mp4",
    "media.\u00e9",
    "media.a.b",
]


def pick_case(names: list[str]) -> dict[str, Any]:
    try:
        return {"names": names, "out": pick_media_file(names)}
    except Exception as e:
        return {"names": names, **error_of(e)}


BASENAMES = [
    "https://e.org/a/b.png?x=1",
    "https://e.org/a/b/",
    "https://e.org/",
    "https://e.org",
    "https://e.org/\u00e9t\u00e9 x.jpg",
    "https://e.org/a?b/c",
    "https://e.org/" + "n" * 200,
    "https://e.org/%20/",
    "https://e.org/a//",
    "",
    "a.b:c;d",
]


# ---------- runs ----------


def tiny_gif() -> bytes:
    return base64.b64decode("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7")


PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d49444154789c6360000002000100e221bc330000000049454e44ae426082"
)


TINY = (OUT / "2026-10-03_tiny.mp4").read_bytes()


def media_bytes(rng: random.Random) -> tuple[str, bytes]:
    return rng.choice(
        [("mp4", TINY), ("mp4", TINY), ("png", PNG), ("gif", tiny_gif()), ("txt", b"hello text\n")]
    )


PROXIES = [None, None, "http://gluetun:8888", "http://user:pass@gluetun:8888"]


def scenario(rng: random.Random, proxy: str | None) -> dict[str, Any]:
    stdout: list[str] = []
    for _ in range(rng.randint(0, 6)):
        r = rng.random()
        if r < 0.6:
            total = rng.choice(["2860", "NA", "0", "1048576", "123456789"])
            est = rng.choice(["NA", "5000.5", "0"])
            done = rng.choice(["0", "1024", "2860", "NA", "999999", "5e6"])
            stdout.append(f"HDPROGRESS {done} {total} {est}")
        else:
            stdout.append(rng.choice(STDOUT_LINES))
    stderr = stderr_text(rng)
    if proxy and rng.random() < 0.4:
        stderr += f"ERROR: Unable to connect to proxy {proxy}: refused\n"
    files: dict[str, str] = {}
    kind = rng.random()
    if kind < 0.6:
        ext, data = media_bytes(rng)
        files[f"media.{ext}"] = {"fixture": "2026-10-03_tiny.mp4"} if data == TINY else {"b64": b64(data)}
        r = rng.random()
        if r < 0.75:
            m = mutation(rng, rng.choice(INFO_FIXTURES))
            if rng.random() < 0.3:
                m["patch"] = '{"del": [], "set": {}}'
            patch = json.loads(m["patch"])
            patch["set"]["cookies"] = "auth=SECRET"
            m["patch"] = json.dumps(patch)
            files["media.info.json"] = {"info": m["base"], "patch": m["patch"]}
        elif r < 0.9:
            files["media.info.json"] = {"b64": b64(rng.choice(RAW_TEXTS).encode())}
    elif kind < 0.7:
        files["media.f1.mp4"] = {"b64": b64(b"v")}
        files["media.f2.m4a"] = {"b64": b64(b"a")}
    elif kind < 0.8:
        files["media.mp4.part"] = {"b64": b64(b"p")}
    exit_code = rng.choice([0, 0, 0, 1, 2])
    return {"stdout": stdout, "stderr": stderr, "files": files, "exit": exit_code}


def direct_web(rng: random.Random, url: str) -> dict[str, Any]:
    """The scripted web for a direct fallback: URL → [status, headers, body b64]."""
    status = rng.choice([200, 200, 200, 200, 429, 404, 403, 500, 400, 302])
    ctype = rng.choice(["image/png", "IMAGE/PNG; charset=x", "image/gif", "text/html", None, "image/png"])
    body = rng.choice([PNG, tiny_gif(), b"<html></html>", b"", (OUT / "2026-10-03_tiny.mp4").read_bytes()])
    headers: list[list[str]] = []
    if ctype is not None:
        headers.append(["Content-Type", ctype])
    for name, value in [
        ["ETag", '"x"'],
        ["Last-Modified", "Wed, 01 Jan 2025 00:00:00 GMT"],
        ["Server", "fake"],
        ["X-Other", "1"],
    ]:
        if rng.random() < 0.5:
            headers.append([name, value])
    routes: dict[str, Any] = {}
    if status == 302:
        final = url.rsplit("/", 1)[0] + "/final.png"
        routes[url] = [302, [["Location", final]], ""]
        routes[final] = [200, headers, b64(body)]
    else:
        routes[url] = [status, headers, b64(body)]
    return routes


def run_cases(rng: random.Random, n: int) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    scenarios: dict[str, Any] = {}
    cases: list[dict[str, Any]] = []
    fixed = [
        {
            "stdout": ["HDPROGRESS 0 2860 NA", "HDPROGRESS 1024 2860 NA", "HDPROGRESS 2860 2860 NA"],
            "stderr": "",
            "files": {
                "media.mp4": {"fixture": "2026-10-03_tiny.mp4"},
                "media.info.json": {"info": "twitter", "patch": '{"del": [], "set": {"cookies": "S"}}'},
            },
            "exit": 0,
        },
        {"stdout": [], "stderr": "ERROR: Unsupported URL: x\n", "files": {}, "exit": 1},
    ]
    for i in range(n + len(fixed)):
        name = f"s{i}"
        proxy = rng.choice(PROXIES)
        sc = fixed[i] if i < len(fixed) else scenario(rng, proxy)
        unsupported = i == 1 or rng.random() < 0.2
        if unsupported and i >= len(fixed):
            sc = {**sc, "stderr": sc["stderr"] + "ERROR: Unsupported URL: whatever\n", "exit": 1}
        scenarios[name] = sc
        config: dict[str, Any] = {"format": rng.choice(["b", "bestvideo", "best[height<=720]"])}
        if rng.random() < 0.3:
            config["socket_timeout_s"] = rng.choice([30, 12.5, "7", True])
        if rng.random() < 0.3:
            config["retries"] = rng.choice([3, 0, "infinite"])
        if rng.random() < 0.3:
            config["max_filesize_mb"] = rng.choice([4096, 1.9, "12", True, -1])
        if rng.random() < 0.3:
            config["max_image_mb"] = rng.choice([100, 0, 0.5, "1"])
        if unsupported:
            url = f"http://img.example.org/p/{name}"
            web = direct_web(rng, url)
        else:
            url = f"http://example.org/v/{name}"  # http: the Rust test serves it through a plain proxy
            web = {}
        cases.append(
            {
                "name": name,
                "url": url,
                "proxy": proxy,
                "label": "vpn" if proxy else "direct",
                "config": config,
                "web": web,
            }
        )
    return scenarios, cases


def write_bin(directory: Path, scenarios_path: Path) -> str:
    directory.mkdir(parents=True, exist_ok=True)
    script = directory / "yt-dlp"
    script.write_text(
        f'#!/bin/sh\nMEDIA_INGEST_SCENARIOS="{scenarios_path}" exec "{sys.executable}" "{FAKE}" "$@"\n'
    )
    script.chmod(0o755)
    return str(script)


async def run_one(case: dict[str, Any], scenarios_path: Path) -> dict[str, Any]:
    MediaIngest._tool_version = None  # pyright: ignore[reportPrivateUsage]
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        seen.append(url)
        route = case["web"].get(url)
        if route is None:
            return httpx.Response(404, content=b"not found")
        status, headers, body = route
        return httpx.Response(status, headers=[tuple(h) for h in headers], content=base64.b64decode(body))

    out: dict[str, Any] = {"case": case}
    with tempfile.TemporaryDirectory() as tmp:
        scratch = Path(tmp) / "scratch"
        binary = write_bin(Path(tmp) / "bin", scenarios_path)
        config = {**ADAPTER.meta.config, **case["config"], "ytdlp_bin": binary}
        route = ResolvedRoute(label=case["label"], proxy=case["proxy"])
        async with httpx.AsyncClient(transport=httpx.MockTransport(handler), follow_redirects=True) as client:
            ctx = FakeContext(ADAPTER, scratch=scratch, config=config, route=route, http=client)
            try:
                summary = await ADAPTER.run(ctx, IngestInput.model_validate({"url": case["url"]}))
                out["summary"] = summary.model_dump(mode="json")
            except Exception as e:
                out["error"] = error_of(e)
        call_file = scratch / "ytdlp-call.json"
        if call_file.is_file():
            argv = json.loads(call_file.read_text())["argv"]
            out["argv"] = [a.replace(str(scratch), "<scratch>").replace(binary, "<bin>") for a in argv]
        captures: list[dict[str, Any]] = []
        descriptor_sha = None
        for c in ctx.captures:
            entry = {k: c.get(k) for k in ("mime", "source_url", "origin", "original_name")}
            if c.get("original_name") == "request.json":
                descriptor = json.loads(ctx.blobs[c["sha256"]])
                descriptor["fetched_at"] = "<masked>"
                entry["descriptor"] = descriptor
                descriptor_sha = c["sha256"]
            else:
                entry["sha256"] = c["sha256"]
            captures.append(entry)
        out["captures"] = captures
        results = [finite(r.model_dump(mode="json")) for r in ctx.results]
        for r in results:
            if descriptor_sha is not None and r.get("metadata_sha256") == descriptor_sha:
                r["metadata_sha256"] = "<descriptor>"
        out["results"] = results
        out["progress"] = [[float(p), m] for p, m in ctx.progress_calls]
        out["log"] = [[level, event] for level, event, _ in ctx.log.lines]
        out["fetched"] = seen
    return out


# ---------- build ----------


def build(fuzz: int, seed: int, out_dir: Path) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    files: dict[str, str] = {}
    files["inputs.json"] = dump(
        {
            "schema": IngestInput.model_json_schema(),
            "cases": [verdict(r) for r in input_cases(rng, 80 * fuzz)],
        }
    )

    items: list[dict[str, Any]] = []
    for name in INFO_FIXTURES:
        for d in DOWNLOADS[:3]:
            items.append(item_case({"base": name, "patch": '{"del": [], "set": {}}'}, d))
    items.append(item_case({"base": None, "patch": '{"del": [], "set": {}}'}, DOWNLOADS[0]))
    for _ in range(250 * fuzz):
        m = mutation(rng, rng.choice(INFO_FIXTURES) if rng.random() < 0.8 else None)
        items.append(item_case(m, rng.choice(DOWNLOADS)))

    classify = [
        classify_case(c["stderr"])
        for c in json.loads((OUT / "2026-10-03_ytdlp_errors.json").read_text())["cases"]
    ]
    classify += [classify_case(line) for line in STDERR_LINES]
    classify += [classify_case(stderr_text(rng)) for _ in range(150 * fuzz)]

    no_file = []
    for _ in range(30 * fuzz):
        text = "\n".join(rng.choice(STDOUT_LINES) for _ in range(rng.randint(0, 3)))
        e = no_file_error(text)
        no_file.append({"stdout": text, "class": e.error_class, "message": e.message})

    progress = [progress_case(line) for line in PROGRESS]
    mb = [
        [n, _mb(n)]
        for n in [0, 1, 52428, 52429, 104857, 1048576, 1572864, 1625293, 2**40, 10**30, -5, 157286]
    ]
    for _ in range(40 * fuzz):
        n = rng.choice([rng.randint(0, 10**10), rng.randint(0, 10**7)])
        mb.append([n, _mb(n)])

    picks = [pick_case(rng.sample(NAMES, rng.randint(0, 5))) for _ in range(60 * fuzz)]
    basenames = [[u, _basename(u)] for u in BASENAMES]

    files["parse.json"] = dump(
        {
            "items": items,
            "raw_infos": raw_cases(rng, 20 * fuzz),
            "classify": classify,
            "no_file": no_file,
            "progress": progress,
            "mb": mb,
            "pick": picks,
            "basename": basenames,
        }
    )

    scenarios, cases = run_cases(rng, 60 * fuzz)
    files["runs_scenarios.json"] = dump(scenarios)
    out_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        scenarios_path = Path(tmp) / "runs_scenarios.json"
        scenarios_path.write_text(files["runs_scenarios.json"])

        async def all_runs() -> list[dict[str, Any]]:
            return [await run_one(c, scenarios_path) for c in cases]

        files["runs.json"] = dump(asyncio.run(all_runs()))
    return files


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed, args.out)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale media_ingest fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
