"""Parity fixtures for the `heimdall-adapter-geo-tiles` crate (card A12, ADR-0043), written by the
Python reference adapter `heimdall/adapters/geo_tiles/` and Pillow.

The Rust tests in `adapters/heimdall-adapter-geo-tiles/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/geo_tiles_fixtures.py

The test kit imports most of the backend (`apt-get install libicu-dev pkg-config libmagic-dev`).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `GEO_TILES_PARITY_DIR` at
DIR to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `TilesInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `runs.json`: tile images made here in many formats and modes (base64), and runs of the adapter
  on `FakeContext` whose tile service answers from them in call order: the summary or the error,
  the tile requests, results, progress and the capture's keyword arguments. The mosaic's
  compressed bytes (and so its SHA-256) depend on the zlib build, so the mosaic is described by
  its chunk types, its IHDR, the SHA-256 of the decompressed IDAT stream (Pillow's per-row filter
  choice and the filtered rows) and the SHA-256 of its pixels.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import io
import json
import random
import re
import struct
import sys
import zlib
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from PIL import Image
from pydantic import ValidationError

from heimdall.adapters.base import MapTile
from heimdall.adapters.geo_tiles import ADAPTER
from heimdall.adapters.geo_tiles.adapter import TilesInput
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-geo-tiles" / "tests" / "fixtures"

I64_MAX = 2**63 - 1


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

LATS = [0, 52.5163, -33.9, 85.05, -85.05, 85.0500001, -85.06, 90, 1e300, "12.5", " 7 ", "nan", "inf",
        "-inf", "x", "", True, False, None, [], {}, -0.0, I64_MAX, "1e2", "1_0"]
LONS = [0, 13.3777, 179.99, -180, 180, 180.0001, -181, "45", "nan", "inf", True, None, [], {}, "1,5", -0.0]
ZOOMS = [1, 18, 22, 0, 23, -1, 3.0, 3.5, "5", " 5 ", "5.0", "x", True, False, None, [], {}, I64_MAX, 1e20]
SPANS = [1, 3, 5, 9, 0, 10, 2, 7, 3.0, "3", 2.5, None, True, [], "x"]
SOURCES = ["sat", "", "osm", None, 5, 1.5, True, [], {}, "ü"]
FIELDS: dict[str, list[Any]] = {
    "latitude": LATS,
    "longitude": LONS,
    "zoom": ZOOMS,
    "span": SPANS,
    "source": SOURCES,
}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    base = {"latitude": 10.0, "longitude": 20.0}
    cases: list[Any] = [base, {}, [], "x", None, 5, {"latitude": 1}, {**base, "extra": 1}]
    for field, values in FIELDS.items():
        for value in values:
            cases.append({**base, field: value})
    for _ in range(150 * k):
        raw: dict[str, Any] = {}
        for field, values in FIELDS.items():
            if rng.random() < (0.9 if field in base else 0.5):
                raw[field] = rng.choice(values)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = TilesInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- tile images ----------


def chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def raw_png(w: int, h: int, color_type: int, depth: int, rows: bytes | None = None, idat: bytes | None = None) -> bytes:
    """A PNG written by hand (16-bit RGB, or a header with a size the pixels don't have)."""
    ihdr = struct.pack(">IIBBBBB", w, h, depth, color_type, 0, 0, 0)
    if idat is None:
        idat = zlib.compress(rows or b"")
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def pattern(rng: random.Random, mode: str, w: int, h: int) -> Image.Image:
    """Gradients with sharp edges, so a resize has something to get wrong."""
    a, b, c = rng.randrange(1, 9), rng.randrange(1, 9), rng.randrange(256)
    rgb = Image.new("RGB", (w, h))
    rgb.putdata(
        [
            (
                (x * a + c) % 256,
                (y * b + c // 2) % 256,
                ((x ^ y) * 3 + (x * y) % 7) % 256,
            )
            for y in range(h)
            for x in range(w)
        ]
    )
    if mode == "RGB":
        return rgb
    if mode == "P":
        return rgb.quantize(32)
    return rgb.convert(mode)


def save(img: Image.Image, fmt: str, **kw: Any) -> bytes:
    out = io.BytesIO()
    img.save(out, format=fmt, **kw)
    return out.getvalue()


def tile_images(rng: random.Random, k: int) -> dict[str, bytes]:
    imgs: dict[str, bytes] = {}
    for i in range(4):
        imgs[f"rgb{i}"] = save(pattern(rng, "RGB", 256, 256), "PNG")
    imgs["rgb512"] = save(pattern(rng, "RGB", 512, 512), "PNG")
    imgs["rgb300x200"] = save(pattern(rng, "RGB", 300, 200), "PNG")
    imgs["rgb64"] = save(pattern(rng, "RGB", 64, 64), "PNG")
    imgs["tall"] = save(pattern(rng, "RGB", 2, 300), "PNG")
    imgs["L"] = save(pattern(rng, "L", 256, 256), "PNG")
    imgs["LA"] = save(pattern(rng, "LA", 256, 256), "PNG")
    imgs["RGBA"] = save(pattern(rng, "RGBA", 256, 256), "PNG")
    imgs["P"] = save(pattern(rng, "P", 256, 256), "PNG")
    imgs["P_trns"] = save(pattern(rng, "P", 256, 256), "PNG", transparency=3)
    imgs["L_trns"] = save(pattern(rng, "L", 128, 128), "PNG", transparency=40)
    imgs["one_bit"] = save(pattern(rng, "1", 256, 256), "PNG")
    imgs["I16"] = save(pattern(rng, "L", 256, 256).convert("I").point(lambda v: v * 3).convert("I;16"), "PNG")
    rows = b"".join(b"\x00" + bytes(rng.randrange(256) for _ in range(6 * 32)) for _ in range(32))
    imgs["rgb16"] = raw_png(32, 32, 2, 16, rows)
    rows = b"".join(b"\x00" + bytes(rng.randrange(256) for _ in range(4 * 32)) for _ in range(32))
    imgs["la16"] = raw_png(32, 32, 4, 16, rows)
    imgs["jpeg"] = save(pattern(rng, "RGB", 256, 256), "JPEG", quality=70)
    imgs["jpeg_L"] = save(pattern(rng, "L", 256, 256), "JPEG", quality=70)
    imgs["jpeg512"] = save(pattern(rng, "RGB", 512, 512), "JPEG", quality=60)
    imgs["webp"] = save(pattern(rng, "RGB", 256, 256), "WEBP", quality=70)
    imgs["webp_rgba"] = save(pattern(rng, "RGBA", 256, 256), "WEBP", lossless=True)
    imgs["garbage"] = b"<html>404 not found</html>"
    imgs["empty"] = b""
    imgs["png_cut"] = imgs["rgb0"][: len(imgs["rgb0"]) // 2]
    imgs["jpeg_cut"] = imgs["jpeg"][: len(imgs["jpeg"]) // 2]
    # A header bigger than 4096x4096 (the adapter refuses it) and one past Pillow's bomb limit
    # (Pillow refuses to open it, so the tile stays grey).
    imgs["too_large"] = raw_png(5000, 4000, 2, 8, idat=zlib.compress(b"\x00" * 64))
    imgs["bomb"] = raw_png(20000, 20000, 2, 8, idat=zlib.compress(b"\x00" * 64))
    imgs["at_limit"] = raw_png(4096, 4096, 0, 1, idat=zlib.compress(b"\x00" * 64))
    # What Pillow opens: a header then IEND (too large, before any pixel); not a header alone, a
    # header with a wrong checksum or a mode Pillow lacks (grey).
    sig = b"\x89PNG\r\n\x1a\n"
    header = chunk(b"IHDR", struct.pack(">IIBBBBB", 5000, 4000, 8, 2, 0, 0, 0))
    imgs["large_header_iend"] = sig + header + chunk(b"IEND", b"")
    imgs["large_header_alone"] = sig + header
    imgs["large_header_bad_crc"] = sig + header[:-4] + b"\0\0\0\0" + chunk(b"IDAT", b"x")
    imgs["bad_mode"] = raw_png(16, 16, 2, 4, idat=zlib.compress(b"\x00" * 64))
    for i in range(3 * (k - 1)):
        mode = rng.choice(["RGB", "L", "RGBA", "P", "LA"])
        w, h = rng.choice([(256, 256), (256, 256), (512, 512), (rng.randint(1, 400), rng.randint(1, 400))])
        fmt = rng.choice(["PNG", "PNG", "JPEG", "WEBP"])
        if fmt == "JPEG" and mode not in ("RGB", "L"):
            mode = "RGB"
        imgs[f"fuzz{i}"] = save(pattern(rng, mode, w, h), fmt)
    return imgs


def describe_png(png: bytes) -> dict[str, Any]:
    """The mosaic's chunk types (IDAT runs as one), IHDR, decompressed IDAT stream and pixels."""
    assert png[:8] == b"\x89PNG\r\n\x1a\n"
    chunks: list[str] = []
    ihdr = ""
    idat = b""
    i = 8
    while i < len(png):
        (n,) = struct.unpack(">I", png[i : i + 4])
        kind = png[i + 4 : i + 8]
        data = png[i + 8 : i + 8 + n]
        i += 12 + n
        if kind == b"IHDR":
            ihdr = data.hex()
        if kind == b"IDAT":
            idat += data
            if chunks and chunks[-1] == "IDAT":
                continue
        chunks.append(kind.decode())
    with Image.open(io.BytesIO(png)) as img:
        pixels = hashlib.sha256(img.tobytes()).hexdigest()
        mode, size = img.mode, list(img.size)
    return {
        "chunks": chunks,
        "IHDR": ihdr,
        "stream_sha256": hashlib.sha256(zlib.decompress(idat)).hexdigest(),
        "mode": mode,
        "size": size,
        "pixels_sha256": pixels,
    }


# ---------- runs ----------

T0 = datetime(2026, 12, 18, tzinfo=UTC)


def tile_answer(rng: random.Random, name: str | None, *, source: str | None = None) -> dict[str, Any] | None:
    if name is None:
        return None
    at = T0 + timedelta(seconds=rng.randrange(0, 10**6), microseconds=rng.choice([0, rng.randrange(10**6)]))
    if rng.random() < 0.2:
        at = at.astimezone(timezone(timedelta(hours=rng.choice([2, -5, 5.5]))))
    return {"image": name, "source": source, "fetched_at": at.isoformat()}


def tiles_fn(answers: list[Any], imgs: dict[str, bytes], ctx_box: list[FakeContext], cancel_after: int | None):
    calls = [0]

    def get(source: str | None, z: int, x: int, y: int) -> MapTile | None:
        i = calls[0]
        calls[0] += 1
        if cancel_after is not None and calls[0] >= cancel_after:
            ctx_box[0].cancelled.set()
        answer = answers[i % len(answers)] if answers else None
        if answer is None:
            return None
        return MapTile(
            source=answer["source"] or source or "sat",
            z=z,
            x=x,
            y=y,
            data=imgs[answer["image"]],
            mime="image/png",
            url=f"https://t.example.org/{z}/{x}/{y}.png",
            fetched_at=datetime.fromisoformat(answer["fetched_at"]),
        )

    return get


def py_crash(exc: BaseException) -> str:
    return f"{type(exc).__name__}: {re.sub(r' at 0x[0-9a-f]+>', '>', str(exc))}"


async def run_one(case: dict[str, Any], imgs: dict[str, bytes]) -> dict[str, Any]:
    box: list[FakeContext] = []
    get = tiles_fn(case["answers"], imgs, box, case["cancel_after"])
    config = dict(ADAPTER.meta.config)
    if case["config"] is not None:
        config = {**config, **case["config"]} if not case.get("replace_config") else dict(case["config"])
    ctx = FakeContext(ADAPTER, config=config, tiles=get)
    box.append(ctx)
    if case["cancel_after"] == 0:
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    inp = TilesInput.model_validate(case["input"])
    out["summary"] = out["error"] = out["crash"] = None
    try:
        summary = await ADAPTER.run(ctx, inp)
        out["summary"] = summary.model_dump(mode="json")
    except AdapterError as e:
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    except asyncio.CancelledError:
        out["error"] = {"class": "Cancelled", "message": ""}
    except Exception as e:
        out["crash"] = py_crash(e)
    out["tile_requests"] = [list(r) for r in ctx.tile_requests]
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["captures"] = [
        {
            "sha256_is_blob": c["sha256"] in ctx.blobs,
            "png": describe_png(ctx.blobs[c["sha256"]]),
            **{key: c.get(key) for key in ("mime", "derived_from", "original_name", "transform", "origin", "source_url")},
        }
        for c in ctx.captures
    ]
    return out


def run_cases(rng: random.Random, imgs: dict[str, bytes], k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        inp: dict[str, Any],
        names: list[str | None],
        *,
        config: Any = None,
        cancel_after: int | None = None,
        source: str | None = None,
        replace_config: bool = False,
    ) -> None:
        case = {
            "input": inp,
            "answers": [tile_answer(rng, n, source=source) for n in names],
            "config": config,
            "cancel_after": cancel_after,
        }
        if replace_config:
            case["replace_config"] = True
        cases.append(case)

    rgb = ["rgb0", "rgb1", "rgb2", "rgb3"]
    add({"latitude": 52.5163, "longitude": 13.3777, "zoom": 17, "span": 3}, rgb)
    add({"latitude": 10.0, "longitude": 10.0, "zoom": 12, "span": 3, "source": "sat"}, [None] + ["rgb512"] * 8)
    add({"latitude": 0.0, "longitude": 179.99, "zoom": 3, "span": 3}, rgb)
    add({"latitude": 0.0, "longitude": -180, "zoom": 3, "span": 3}, rgb)
    add({"latitude": 85.05, "longitude": 0, "zoom": 1, "span": 3}, rgb)
    add({"latitude": -85.05, "longitude": 100, "zoom": 2, "span": 5}, rgb + [None])
    add({"latitude": 47.0, "longitude": 8.0, "zoom": 22, "span": 1}, ["rgb2"])
    add({"latitude": 47.0, "longitude": 8.0}, rgb)  # zoom 18 and span 3 by default
    add({"latitude": -0.0, "longitude": -0.0, "zoom": 5, "span": 1}, ["rgb1"])
    add({"latitude": 1.234565, "longitude": -2.000005, "zoom": 9, "span": 1}, ["rgb1"])
    add({"latitude": 0, "longitude": 0, "span": 2}, rgb)
    add({"latitude": 0, "longitude": 0, "span": 7}, rgb)
    add({"latitude": 0, "longitude": 0, "span": 9}, rgb)
    add({"latitude": 0, "longitude": 0, "span": 7, "zoom": 4}, rgb, config={"max_span": 7})
    add({"latitude": 0, "longitude": 0, "span": 5}, rgb, config={"max_span": 4.9})
    add({"latitude": 0, "longitude": 0, "span": 3}, rgb, config={"max_span": "3"})
    add({"latitude": 0, "longitude": 0, "span": 5}, rgb, config={"max_span": "3"})
    add({"latitude": 0, "longitude": 0, "span": 3}, rgb, config={"max_span": True})
    add({"latitude": 0, "longitude": 0, "span": 3}, rgb, config={"max_span": "abc"})
    add({"latitude": 0, "longitude": 0, "span": 3}, rgb, config={"max_span": None})
    add({"latitude": 0, "longitude": 0, "span": 3}, rgb, config={"max_span": [3]})
    add({"latitude": 0, "longitude": 0, "span": 3}, rgb, config={}, replace_config=True)
    add({"latitude": 0, "longitude": 0, "span": 5}, rgb, config={}, replace_config=True)
    add({"latitude": 0, "longitude": 0, "span": 1}, [None])
    add({"latitude": 0, "longitude": 0, "span": 3, "zoom": 6}, [None])
    add({"latitude": 3, "longitude": 4, "span": 3, "zoom": 6}, rgb, cancel_after=0)
    add({"latitude": 3, "longitude": 4, "span": 3, "zoom": 6}, rgb, cancel_after=4)
    add({"latitude": 3, "longitude": 4, "span": 3, "zoom": 6}, rgb, cancel_after=9)
    add({"latitude": 3, "longitude": 4, "span": 3, "zoom": 6, "source": "osm"}, rgb, source="osm-real")
    add({"latitude": 3, "longitude": 4, "span": 3, "zoom": 6}, ["rgb0"] * 4 + [None] + ["rgb1"] * 4)
    add({"latitude": 3, "longitude": 4, "span": 3, "zoom": 6}, [None, None, "rgb3", None, None])
    modes = ["L", "LA", "RGBA", "P", "P_trns", "L_trns", "one_bit", "I16", "rgb16", "la16", "jpeg", "jpeg_L",
             "jpeg512", "webp", "webp_rgba", "rgb300x200", "rgb64", "tall", "garbage", "empty", "png_cut",
             "jpeg_cut", "bomb", "at_limit", "large_header_alone", "large_header_bad_crc", "bad_mode"]
    for i in range(0, len(modes), 9):
        add({"latitude": 40, "longitude": -3, "span": 3, "zoom": 10}, modes[i : i + 9])
    for name in modes:
        add({"latitude": 40, "longitude": -3, "span": 1, "zoom": 11}, [name])
    add({"latitude": 40, "longitude": -3, "span": 3, "zoom": 10}, rgb + ["too_large"])
    add({"latitude": 40, "longitude": -3, "span": 1, "zoom": 10}, ["too_large"])
    add({"latitude": 40, "longitude": -3, "span": 1, "zoom": 10}, ["large_header_iend"])
    names = [n for n in imgs if n not in ("too_large", "large_header_iend")]
    for _ in range(12 * k):
        span = rng.choice([1, 1, 3, 3, 5])
        z = rng.randint(1, 22)
        inp: dict[str, Any] = {
            "latitude": rng.choice([rng.uniform(-85.05, 85.05), round(rng.uniform(-85.05, 85.05), rng.randint(0, 6))]),
            "longitude": rng.choice([rng.uniform(-180, 180), rng.choice([-180, 180, 179.999, -179.999])]),
            "zoom": z,
            "span": span,
        }
        if rng.random() < 0.3:
            inp["source"] = rng.choice(["sat", "osm", "esri"])
        answers = [rng.choice(names + [None]) if rng.random() < 0.3 else rng.choice(rgb) for _ in range(span * span)]
        if rng.random() < 0.05:
            answers.append("too_large")
        add(inp, answers, cancel_after=rng.choice([None] * 9 + [rng.randint(0, span * span)]))
    return cases


async def build_runs(rng: random.Random, k: int) -> dict[str, Any]:
    imgs = tile_images(rng, k)
    runs = [await run_one(case, imgs) for case in run_cases(rng, imgs, k)]
    return {"images": {n: base64.b64encode(b).decode() for n, b in imgs.items()}, "runs": runs}


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)
    inputs = {
        "schema": TilesInput.model_json_schema(),
        "cases": [verdict(raw) for raw in input_cases(rng, k)],
    }
    runs = asyncio.run(build_runs(rng, k))
    return {"inputs.json": dump(inputs), "runs.json": dump(runs)}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=12)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [n for n, text in files.items() if (args.out / n).read_text() != text]
        if stale:
            sys.stderr.write(f"stale fixtures: {', '.join(stale)}; rerun {Path(__file__).name}\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
