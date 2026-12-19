"""Parity fixtures for the `heimdall-adapter-media-thumbs` crate (card A6, ADR-0043), written by the
Python reference adapter `heimdall/adapters/media_thumbs/` run on its own test kit (`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-media-thumbs/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_thumbs_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `MEDIA_THUMBS_PARITY_DIR` at
DIR to run the Rust tests on them). Every image is drawn by Pillow and every value is made up; the
seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `ThumbsInput.model_json_schema()`, and raw job inputs with pydantic's verdict:
  `model_dump(mode="json")` when accepted, the errors' `loc` and `msg` when refused.
- `images.json`: thumbnails (base64) of every accepted format and many that are not, broken ones,
  and headers that claim huge sizes, with `image_kind`'s verdict under a few `max_pixels` limits.
- `runs.json`: runs of the adapter on `FakeContext` against a made-up CDN (`routes`: what each URL
  answers: a status, headers, an image from `images.json` or raw bytes, or a connection error):
  the URLs requested in order, results, progress calls, captures, log lines, and the summary or the
  error's class and message.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import io
import json
import random
import re
import struct
import sys
import zlib
from pathlib import Path
from typing import Any

import httpx
from PIL import Image
from pydantic import ValidationError

from heimdall.adapters.media_thumbs import ADAPTER
from heimdall.adapters.media_thumbs.adapter import Skip, ThumbsInput, image_kind
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-media-thumbs" / "tests" / "fixtures"

CDN = "http://avatars.example-cdn.net"
CDN2 = "http://thumbs.example-cdn.org"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- images ----------


def save(img: Image.Image, fmt: str, **kw: Any) -> bytes:
    out = io.BytesIO()
    img.save(out, format=fmt, **kw)
    return out.getvalue()


def picture(mode: str = "RGB", size: tuple[int, int] = (64, 48)) -> Image.Image:
    """Half dark, half coloured, with a gradient: enough structure for a pHash."""
    img = Image.new("RGB", size, (200, 30, 30))
    for x in range(size[0]):
        for y in range(size[1]):
            if x < size[0] // 2:
                img.putpixel((x, y), (10, 10, 10))
            else:
                img.putpixel((x, y), (200, (x * 7 + y * 3) % 256, (y * 11) % 256))
    if mode == "RGBA":
        rgba = img.convert("RGBA")
        rgba.putalpha(Image.linear_gradient("L").resize(size))
        return rgba
    return img.convert(mode)


def png_chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def png_header_only(width: int, height: int) -> bytes:
    """A PNG signature and IHDR claiming this size, then a tiny broken IDAT and IEND."""
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + png_chunk(b"IDAT", zlib.compress(b"\0" * 16))
        + png_chunk(b"IEND", b"")
    )


def gif_bigger_frame() -> bytes:
    """A GIF whose first frame reaches past the logical screen: Pillow grows the size to fit."""
    raw = bytearray(save(picture("P", (40, 30)), "GIF"))
    raw[6:10] = struct.pack("<HH", 20, 10)  # logical screen 20x10, frame stays 40x30
    return bytes(raw)


def gif_offset_frame() -> bytes:
    raw = bytearray(save(picture("P", (40, 30)), "GIF"))
    i = raw.index(b",")  # the first image descriptor
    raw[i + 1 : i + 5] = struct.pack("<HH", 5, 7)  # frame at (5, 7): reaches 45x37
    return bytes(raw)


def bmp_top_down() -> bytes:
    raw = bytearray(save(picture("RGB", (16, 12)), "BMP"))
    (height,) = struct.unpack_from("<i", raw, 22)
    struct.pack_into("<i", raw, 22, -height)
    return bytes(raw)


def flip(raw: bytes, at: int) -> bytes:
    out = bytearray(raw)
    out[at] ^= 0xFF
    return bytes(out)


def images() -> dict[str, bytes]:
    rgb = picture()
    small = picture("RGB", (24, 18))
    frames = [picture("RGB", (24, 18)), picture("RGB", (24, 18)).rotate(90)]
    png = save(rgb, "PNG")
    jpeg = save(rgb, "JPEG", quality=85)
    webp = save(small, "WEBP", quality=80)
    gif = save(small.convert("P"), "GIF")
    bmp = save(small, "BMP")
    exif = Image.Exif()
    exif[0x0112] = 6  # orientation: rotate; Pillow reports the stored size
    out: dict[str, bytes] = {
        # accepted formats
        "png_rgb": png,
        "png_rgba": save(picture("RGBA", (24, 18)), "PNG"),
        "png_l": save(picture("L", (24, 18)), "PNG"),
        "png_la": save(picture("RGBA", (24, 18)).convert("LA"), "PNG"),
        "png_p": save(small.convert("P"), "PNG"),
        "png_p_trns": save(small.convert("P"), "PNG", transparency=3),
        "png_1": save(small.convert("1"), "PNG"),
        "png_i16": save(small.convert("I;16"), "PNG"),
        "png_optimized": save(small, "PNG", optimize=True),
        "png_apng": save(frames[0], "PNG", save_all=True, append_images=frames[1:]),
        "png_1x1": save(Image.new("RGB", (1, 1)), "PNG"),
        "png_wide": save(Image.new("RGB", (300, 1), (5, 6, 7)), "PNG"),
        "jpeg_rgb": jpeg,
        "jpeg_progressive": save(rgb, "JPEG", progressive=True),
        "jpeg_grey": save(picture("L"), "JPEG"),
        "jpeg_cmyk": save(small.convert("CMYK"), "JPEG"),
        "jpeg_exif_rotated": save(small, "JPEG", exif=exif),
        "jpeg_odd_size": save(picture("RGB", (17, 9)), "JPEG"),
        "webp_lossy": webp,
        "webp_lossless": save(small, "WEBP", lossless=True),
        "webp_rgba": save(picture("RGBA", (24, 18)), "WEBP", lossless=True),
        "webp_animated": save(frames[0], "WEBP", save_all=True, append_images=frames[1:]),
        "gif": gif,
        "gif_grey": save(picture("L", (24, 18)), "GIF"),
        "gif_transparent": save(small.convert("P"), "GIF", transparency=0),
        "gif_animated": save(
            frames[0].convert("P"), "GIF", save_all=True, append_images=[f.convert("P") for f in frames[1:]]
        ),
        "gif_bigger_frame": gif_bigger_frame(),
        "gif_offset_frame": gif_offset_frame(),
        "bmp_rgb": bmp,
        "bmp_rgba": save(picture("RGBA", (16, 12)), "BMP"),
        "bmp_p": save(small.convert("P"), "BMP"),
        "bmp_1": save(small.convert("1"), "BMP"),
        "bmp_l": save(picture("L", (16, 12)), "BMP"),
        "bmp_top_down": bmp_top_down(),
        # formats Pillow reads that the adapter refuses
        "mpo": save(frames[0], "MPO", save_all=True, append_images=frames[1:]),
        "tiff": save(small, "TIFF"),
        "ico": save(small, "ICO"),
        "ppm": save(small, "PPM"),
        "pcx": save(small, "PCX"),
        "tga": save(small, "TGA"),
        "qoi": save(small, "QOI"),
        # not images
        "empty": b"",
        "html": b"<html>nope</html>",
        "svg": b'<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>',
        "zeros": b"\0" * 1000,
        "text_png_magic": b"\x89PNG and then text",
        "riff_wave": b"RIFF\x24\0\0\0WAVEfmt " + b"\0" * 28,
        "gif_magic_only": b"GIF89a",
        "bm_only": b"BM" + b"\0" * 10,
        "jpeg_magic_only": b"\xff\xd8\xff",
        # broken images of accepted formats
        "png_truncated": png[: len(png) // 2],
        "png_no_iend": png[:-12],
        "png_bad_idat_crc": flip(png, png.index(b"IDAT") + 10),
        "png_bad_ihdr_crc": flip(png, 29),
        "png_header_only": png_header_only(16, 16),
        "jpeg_truncated": jpeg[: len(jpeg) // 2],
        "jpeg_no_eoi": jpeg[:-2],
        "jpeg_header_only": jpeg[:200],
        "webp_truncated": webp[: len(webp) // 2],
        "gif_truncated": gif[: len(gif) // 2],
        "gif_no_trailer": gif[:-1],
        "bmp_truncated": bmp[: len(bmp) // 2],
        # sizes
        "png_claims_5000x5001": png_header_only(5000, 5001),
        "png_claims_5000x5000": png_header_only(5000, 5000),
        "png_claims_bomb": png_header_only(20000, 20000),
    }
    return out


MUTATED = [
    "png_rgb",
    "png_p_trns",
    "jpeg_rgb",
    "jpeg_progressive",
    "webp_lossy",
    "webp_lossless",
    "gif",
    "gif_animated",
    "bmp_rgb",
    "bmp_p",
]


def mutants(imgs: dict[str, bytes], rng: random.Random, k: int) -> dict[str, bytes]:
    """Thumbnails of the accepted formats cut short, as a dropped connection leaves them. (Changed
    bytes are left out: decoders differ in how much corruption they let through; the crate's README
    has the measure.)"""
    out: dict[str, bytes] = {}
    for i in range(20 * k):
        name = rng.choice(MUTATED)
        raw = imgs[name]
        out[f"cut_{i}_{name}"] = raw[: rng.randrange(1, len(raw))]
    return out


MAX_PIXELS = [25_000_000, 3072, 3071, 432, 1, 0]


def stable(reason: str) -> str:
    """Pillow names the BytesIO it read in some messages: its address changes on every run."""
    return re.sub(r"<_io\.BytesIO object at 0x[0-9a-f]+>", "<_io.BytesIO object>", reason)


def image_cases(imgs: dict[str, bytes]) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    for name, raw in imgs.items():
        for max_pixels in MAX_PIXELS:
            try:
                mime, width, height = image_kind(raw, max_pixels=max_pixels)
                verdict: dict[str, Any] = {"mime": mime, "width": width, "height": height}
            except Skip as e:
                verdict = {"skip": stable(str(e))}
            except Exception as e:  # not caught by the adapter: the run would crash
                verdict = {"crash": f"{type(e).__name__}: {e}"}
            cases.append({"image": name, "max_pixels": max_pixels, **verdict})
    return cases


# ---------- inputs ----------

URLS: list[Any] = [
    f"{CDN}/i?id=1",
    "https://avatars.mds.yandex.net/i?id=abc&n=13",
    "http://example.com",
    "HTTP://EXAMPLE.COM/A/B",
    "http://example.com:80/x",
    "https://example.com:443/x",
    "https://example.com:8443/x",
    "http://b\u00fccher.example/caf\u00e9",
    "http://example.com/a b?c d#e f",
    "http://example.com/a^b?c^d",
    "http://user:pw@example.com/x",
    "http://[::1]/x",
    "http://127.0.0.1/x.png",
    "http://api:8000/x",
    "http://example.com/./a/../b",
    "http://example.com/%7Euser",
    "  http://example.com/trim  ",
    "http://example.com/\ttab",
    "ftp://example.com/x",
    "mailto:a@example.com",
    "file:///etc/passwd",
    "//example.com/x",
    "example.com/x",
    "",
    " ",
    "\t\n",
    "http://",
    "http:///x",
    "http://exa mple.com/",
    "http://256.256.256.256/",
    "http://0x7f.1/",
    "https://" + "a" * 2070 + ".com/",
    "https://example.com/" + "a" * 2063,
    "https://example.com/" + "a" * 2064,
    "https://example.com/" + "\u00e9" * 1100,
    1,
    1.5,
    True,
    None,
    [],
    {},
    ["http://example.com"],
]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "urls", 1, True, {}, {"other": 1}, {"urls": None}]
    cases += [{"urls": u} for u in ("http://example.com", {}, {"a": 1}, 3, True, "", [])]
    cases.append({"urls": [f"{CDN}/a", f"{CDN}/a"], "extra": "ignored"})
    for url in URLS:
        cases.append({"urls": [url]})
    cases.append({"urls": [f"{CDN}/{i}" for i in range(200)]})
    cases.append({"urls": [f"{CDN}/{i}" for i in range(201)]})
    cases.append({"urls": [f"{CDN}/{i}" for i in range(199)] + [1, "ftp://x"]})
    cases.append({"urls": [f"{CDN}/{i}" for i in range(200)] + [1]})
    cases.append({"urls": [1] * 250})
    cases.append({"urls": ["x"] * 3})
    for _ in range(200 * k):
        n = rng.choice([1, 2, 3, 5, 8])
        cases.append({"urls": [rng.choice(URLS) for _ in range(n)]})
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = ThumbsInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- runs ----------

IMAGE_NAMES = [
    "png_rgb",
    "png_rgba",
    "jpeg_rgb",
    "jpeg_cmyk",
    "webp_lossy",
    "gif",
    "bmp_rgb",
    "mpo",
    "tiff",
    "html",
    "empty",
    "png_truncated",
    "jpeg_no_eoi",
]


def answer(spec: dict[str, Any], imgs: dict[str, bytes]) -> httpx.Response | None:
    """What a route answers in the Python run (the Rust test server answers the same)."""
    if "error" in spec:
        return None
    if "image" in spec:
        body = imgs[spec["image"]]
    elif "zeros" in spec:
        body = b"\0" * spec["zeros"]
    else:
        body = base64.b64decode(spec.get("body", ""))
    return httpx.Response(spec.get("status", 200), headers=spec.get("headers", []), content=body)


def ok(image: str) -> dict[str, Any]:
    return {"image": image}


def status(code: int, headers: list[list[str]] | None = None) -> dict[str, Any]:
    return {"status": code, "headers": headers or []}


def moved(location: str, code: int = 302) -> dict[str, Any]:
    return {"status": code, "headers": [["Location", location]]}


DOWN = {"error": "connect"}


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        urls: list[str],
        routes: dict[str, dict[str, Any]],
        config: dict[str, Any] | None = None,
        cancelled: bool = False,
    ) -> None:
        cases.append({"urls": urls, "routes": routes, "config": config, "cancelled": cancelled})

    # The Python tests.
    add(
        [f"{CDN}/i?id=1", f"{CDN}/i?id=2", f"{CDN}/i?id=1"],
        {f"{CDN}/i?id=1": ok("png_rgb"), f"{CDN}/i?id=2": ok("png_rgb")},
    )
    add(
        [f"{CDN}/gone", f"{CDN}/html", f"{CDN}/big", f"{CDN}/ok"],
        {
            f"{CDN}/gone": status(404),
            f"{CDN}/html": {"body": base64.b64encode(b"<html>nope</html>").decode()},
            f"{CDN}/big": {"zeros": 3_000_000},
            f"{CDN}/ok": ok("png_rgb"),
        },
    )
    add(
        [f"{CDN}/moved", f"{CDN}/sneaky"],
        {
            f"{CDN}/moved": moved("/final"),
            f"{CDN}/sneaky": moved("http://redis:6379/"),
            f"{CDN}/final": ok("png_rgb"),
        },
    )
    add(["http://127.0.0.1/x.png", "http://api:8000/x"], {})
    add([f"{CDN}/a"], {f"{CDN}/a": DOWN})
    add([f"{CDN}/a"], {f"{CDN}/a": status(429)})
    add([f"{CDN}/a"], {f"{CDN}/a": ok("png_rgb")}, cancelled=True)
    # Every image kind, one run.
    add([f"{CDN}/{n}" for n in IMAGE_NAMES], {f"{CDN}/{n}": ok(n) for n in IMAGE_NAMES})
    # Statuses.
    for code in (200, 201, 204, 304, 400, 401, 403, 404, 410, 418, 451, 499, 500, 502, 503, 504, 599):
        add([f"{CDN}/s"], {f"{CDN}/s": {"status": code, "image": "png_rgb"}})
    add([f"{CDN}/a", f"{CDN}/b"], {f"{CDN}/a": status(500), f"{CDN}/b": DOWN})
    add([f"{CDN}/a", f"{CDN}/b"], {f"{CDN}/a": status(500), f"{CDN}/b": status(404)})
    add(
        [f"{CDN}/a", f"{CDN}/b", f"{CDN}/c"],
        {f"{CDN}/a": ok("png_rgb"), f"{CDN}/b": status(429), f"{CDN}/c": ok("gif")},
    )
    add([f"{CDN}/a", f"{CDN}/a"], {f"{CDN}/a": DOWN})
    add([f"{CDN}/a", "http://10.0.0.1/x"], {f"{CDN}/a": DOWN})
    # Redirects.
    for code in (301, 302, 303, 307, 308):
        add([f"{CDN}/m"], {f"{CDN}/m": moved("/final", code), f"{CDN}/final": ok("jpeg_rgb")})
    for location in (
        "final",
        "../up/final",
        "./x/../final",
        "?q=2",
        "",
        f"{CDN2}/final",
        "//thumbs.example-cdn.org/final",
        "http://localhost/x",
        "http://169.254.169.254/latest",
        "http://[::1]/x",
        "http://foo.internal/x",
        "http://intranet/x",
        "javascript:alert(1)",
        "mailto:a@example.com",
        "localhost:8080/x",
        "http:final",
        "http:/final",
        "http:",
        "http://[::1/x",
        "/final?x=1&y=2",
    ):
        add(
            [f"{CDN}/dir/m"],
            {
                f"{CDN}/dir/m": moved(location),
                f"{CDN}/dir/final": ok("png_rgb"),
                f"{CDN}/up/final": ok("png_rgb"),
                f"{CDN}/final": ok("png_rgb"),
                f"{CDN}/final?x=1&y=2": ok("png_rgb"),
                f"{CDN}/dir/m?q=2": ok("png_rgb"),
                f"{CDN2}/final": ok("gif"),
            },
        )
    add([f"{CDN}/m"], {f"{CDN}/m": status(302)})  # no Location: not followed
    add([f"{CDN}/loop"], {f"{CDN}/loop": moved("/loop")})
    chain = {f"{CDN}/r{i}": moved(f"/r{i + 1}") for i in range(5)}
    chain[f"{CDN}/r5"] = ok("png_rgb")
    for redirects in (None, 0, 1, 4, 5, 6, -1):
        config = (
            None
            if redirects is None
            else {"max_bytes": 2_000_000, "max_pixels": 25_000_000, "max_redirects": redirects}
        )
        add([f"{CDN}/r0", f"{CDN}/r2", f"{CDN}/r5"], chain, config)
    add([f"{CDN}/m"], {f"{CDN}/m": moved("/x"), f"{CDN}/x": DOWN})
    add([f"{CDN}/m"], {f"{CDN}/m": moved("/x"), f"{CDN}/x": status(429)})
    # Config: limits, and values as the environment gives them (strings).
    base = {f"{CDN}/a": ok("png_rgb"), f"{CDN}/b": ok("jpeg_rgb"), f"{CDN}/c": ok("gif")}
    urls = list(base)
    sizes = {n: len(v) for n, v in images().items()}
    for config in (
        {"max_bytes": sizes["png_rgb"], "max_pixels": 25_000_000, "max_redirects": 3},
        {"max_bytes": sizes["png_rgb"] - 1, "max_pixels": 25_000_000, "max_redirects": 3},
        {"max_bytes": 0, "max_pixels": 25_000_000, "max_redirects": 3},
        {"max_bytes": 2_000_000, "max_pixels": 3072, "max_redirects": 3},
        {"max_bytes": 2_000_000, "max_pixels": 3071, "max_redirects": 3},
        {"max_bytes": "2000000", "max_pixels": "432", "max_redirects": "3"},
        {"max_bytes": 2_000_000.0, "max_pixels": 25_000_000.9, "max_redirects": 3.5},
    ):
        add(urls, base, config)
    # Random runs.
    paths = [f"{CDN}/p{i}" for i in range(8)] + [f"{CDN2}/q{i}" for i in range(4)]
    specs: list[dict[str, Any]] = [
        *(ok(n) for n in IMAGE_NAMES),
        status(404),
        status(500),
        status(503),
        status(429),
        DOWN,
        moved("/p0"),
        moved(f"{CDN2}/q1"),
        moved("http://redis:6379/"),
        {"zeros": 2_000_001},
    ]
    for _ in range(60 * k):
        routes = {p: rng.choice(specs) for p in paths if rng.random() < 0.85}
        n = rng.randint(1, 6)
        chosen = [rng.choice([*paths, "http://127.0.0.1/x"]) for _ in range(n)]
        add(chosen, routes, cancelled=rng.random() < 0.05)
    return cases


async def run_one(case: dict[str, Any], imgs: dict[str, bytes]) -> dict[str, Any]:
    requested: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        requested.append(url)
        spec = case["routes"].get(url)
        if spec is None:
            return httpx.Response(404)
        response = answer(spec, imgs)
        if response is None:
            raise httpx.ConnectError("refused", request=request)
        return response

    inp = ThumbsInput.model_validate({"urls": case["urls"]})
    ctx = FakeContext(
        ADAPTER, config=case["config"], http=httpx.AsyncClient(transport=httpx.MockTransport(handler))
    )
    if case["cancelled"]:
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    except Exception as e:  # what the job runner records as InternalError
        out["summary"] = None
        out["error"] = {"class": "InternalError", "message": f"{type(e).__name__}: {e}"}
    out["requested"] = requested
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["captures"] = [
        {
            "sha256": c["sha256"],
            "mime": c.get("mime"),
            "source_url": c.get("source_url"),
            "origin": c.get("origin"),
        }
        for c in ctx.captures
    ]
    out["logs"] = [
        [level, event, {k: stable(v) if isinstance(v, str) else v for k, v in fields.items()}]
        for level, event, fields in ctx.log.lines
    ]
    return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    imgs = images()
    imgs.update(mutants(imgs, rng, k))
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    runs = [asyncio.run(run_one(case, imgs)) for case in run_cases(rng, k)]
    encoded = {name: base64.b64encode(raw).decode() for name, raw in imgs.items()}
    return {
        "inputs.json": dump({"schema": ThumbsInput.model_json_schema(), "cases": inputs}),
        "images.json": dump({"images": encoded, "cases": image_cases(imgs)}),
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
            sys.stderr.write(f"stale media_thumbs fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
