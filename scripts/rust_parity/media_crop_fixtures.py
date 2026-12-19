"""Parity fixtures for the `heimdall-adapter-media-crop` crate (card A5, ADR-0043), written by the
Python reference adapter `heimdall/adapters/media_crop/` and Pillow.

The Rust tests in `adapters/heimdall-adapter-media-crop/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_crop_fixtures.py

The test kit imports most of the backend (`apt-get install libicu-dev pkg-config libmagic-dev`).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `MEDIA_CROP_PARITY_DIR` at
DIR to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `CropInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `crops.json`: images made here in many formats and modes (base64), and `crop_png` on boxes over
  them: the error's type and message, or what the PNG holds. A PNG's compressed bytes depend on the
  zlib build, so the crop is described by its chunks instead: IHDR, PLTE and tRNS as hex, the ICC
  profile decompressed (its SHA-256), the other chunk types in order, and the SHA-256 of the
  decoded scanlines (`Image.tobytes()`).
- `runs.json`: runs of the adapter on `FakeContext`: the summary or the error, results, progress,
  rate tokens and the capture's keyword arguments.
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
import tempfile
import zlib
from pathlib import Path
from typing import Any

from PIL import Image, ImageOps
from pydantic import ValidationError

from heimdall.adapters.media_crop import ADAPTER
from heimdall.adapters.media_crop.adapter import CropInput, crop_png
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-media-crop" / "tests" / "fixtures"

I64_MAX = 2**63 - 1
SHA = "ab" * 32


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

SHAS = [SHA, "0" * 64, "AB" * 32, "ab" * 31, "ab" * 33, "g" * 64, "", 5, None, [], {}, " " + SHA[1:]]
INTS = [
    0,
    1,
    2,
    16,
    -1,
    -5,
    I64_MAX,
    -I64_MAX - 1,
    3.0,
    3.5,
    -0.0,
    1e3,
    1e20,
    "3",
    " 7 ",
    "3.0",
    "3.5",
    "1_0",
    "abc",
    "",
    True,
    False,
    None,
    [],
    {},
    "+5",
    "-2",
]
FIELDS = ["x", "y", "width", "height"]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    base = {"image_sha256": SHA, "x": 0, "y": 0, "width": 20, "height": 20}
    cases: list[Any] = [base, {}, [], "x", None, 5, {"image_sha256": SHA}, {**base, "extra": 1}]
    for sha in SHAS:
        cases.append({**base, "image_sha256": sha})
    for field in FIELDS:
        for value in INTS:
            cases.append({**base, field: value})
        missing = dict(base)
        del missing[field]
        cases.append(missing)
    for _ in range(150 * k):
        raw: dict[str, Any] = {}
        if rng.random() < 0.9:
            raw["image_sha256"] = rng.choice(SHAS)
        for field in FIELDS:
            if rng.random() < 0.9:
                raw[field] = rng.choice(INTS)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = CropInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- images ----------


def chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def raw_png(
    rng: random.Random,
    w: int,
    h: int,
    color_type: int,
    depth: int,
    *,
    trns: bytes | None = None,
    palette: int = 0,
    extra: list[tuple[bytes, bytes]] | None = None,
    idat: bytes | None = None,
    clamp: bool = True,
) -> bytes:
    """A PNG written by hand, for the colour types and depths Pillow can't save."""
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[color_type]
    row_bits = w * channels * depth
    row_bytes = (row_bits + 7) // 8
    rows = b""
    for _ in range(h if idat is None else 0):
        row = bytearray(rng.getrandbits(8) for _ in range(row_bytes))
        if color_type == 3 and palette and clamp:
            # keep indices inside the palette
            if depth == 8:
                row = bytearray(b % palette for b in row)
            else:
                per = 8 // depth
                mask = (1 << depth) - 1
                new = bytearray()
                for byte in row:
                    v = 0
                    for i in range(per):
                        idx = ((byte >> (8 - depth * (i + 1))) & mask) % palette
                        v |= idx << (8 - depth * (i + 1))
                    new.append(v)
                row = new
        rows += b"\x00" + bytes(row)
    out = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, color_type, 0, 0, 0))
    for kind, data in extra or []:
        out += chunk(kind, data)
    if color_type == 3:
        out += chunk(b"PLTE", bytes(rng.getrandbits(8) for _ in range(3 * palette)))
    if trns is not None:
        out += chunk(b"tRNS", trns)
    out += chunk(b"IDAT", zlib.compress(rows) if idat is None else idat)
    return out + chunk(b"IEND", b"")


def bmp_v4(rng: random.Random, w: int, h: int) -> bytes:
    pixels = bytes(rng.getrandbits(8) for _ in range(w * h * 4))
    header = struct.pack("<IiiHHIIiiII", 108, w, h, 1, 32, 3, len(pixels), 2835, 2835, 0, 0)
    header += struct.pack("<IIII", 0xFF0000, 0xFF00, 0xFF, 0xFF000000) + b"\x00" * 52
    offset = 14 + len(header)
    return b"BM" + struct.pack("<IHHI", offset + len(pixels), 0, 0, offset) + header + pixels


def noise(rng: random.Random, mode: str, w: int, h: int) -> Image.Image:
    bands = len(Image.new(mode, (1, 1)).getbands())
    if mode in ("1", "L", "P", "RGB", "RGBA", "LA", "CMYK"):
        data = bytes(rng.getrandbits(8) for _ in range(w * h * bands))
        if mode == "1":
            return Image.frombytes("L", (w, h), data).convert("1", dither=Image.Dither.NONE)
        if mode == "P":
            img = Image.frombytes("L", (w, h), data).convert("P")
            img.putpalette(bytes(rng.getrandbits(8) for _ in range(768)))
            return img
        return Image.frombytes(mode, (w, h), data)
    if mode == "I;16":
        data = b"".join(
            struct.pack("<H", rng.choice([rng.getrandbits(16), rng.getrandbits(8)])) for _ in range(w * h)
        )
        return Image.frombytes("I;16", (w, h), data)
    raise ValueError(mode)


def smooth(rng: random.Random, mode: str, w: int, h: int) -> Image.Image:
    """A gradient with some noise: something a lossy encoder keeps recognisable."""
    img = Image.new("RGB", (w, h))
    a, b = rng.randint(0, 255), rng.randint(0, 255)
    px = img.load()
    assert px is not None
    for y in range(h):
        for x in range(w):
            px[x, y] = ((a + 4 * x) % 256, (b + 5 * y) % 256, (x * y + rng.randint(0, 40)) % 256)
    return img.convert(mode) if mode != "RGB" else img


def save(img: Image.Image, fmt: str, **kw: Any) -> bytes:
    out = io.BytesIO()
    img.save(out, format=fmt, **kw)
    return out.getvalue()


def exif_with(orientation: int) -> Image.Exif:
    exif = Image.Exif()
    exif[0x0112] = orientation
    return exif


def icc() -> bytes:
    from PIL import ImageCms

    profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes()
    # LittleCMS stamps the profile with the time it was made; a fixed date keeps reruns equal.
    return profile[:24] + struct.pack(">6H", 2026, 1, 1, 0, 0, 0) + profile[36:]


def images(rng: random.Random, k: int) -> list[tuple[str, bytes]]:
    out: list[tuple[str, bytes]] = []
    add = lambda name, raw: out.append((name, raw))  # noqa: E731
    icc_bytes = icc()

    # PNG through Pillow, every mode it saves
    for mode in ("1", "L", "LA", "P", "RGB", "RGBA", "I;16"):
        add(f"png_{mode}", save(noise(rng, mode, 37, 23), "PNG"))
    p = noise(rng, "P", 30, 20)
    add("png_P_trns_index", save(p, "PNG", transparency=7))
    add("png_P_trns_bytes", save(p, "PNG", transparency=bytes(rng.getrandbits(8) for _ in range(256))))
    add("png_L_trns", save(noise(rng, "L", 30, 20), "PNG", transparency=40))
    add("png_RGB_trns", save(noise(rng, "RGB", 30, 20), "PNG", transparency=(1, 2, 3)))
    add("png_RGB_icc", save(noise(rng, "RGB", 30, 20), "PNG", icc_profile=icc_bytes))
    add("png_RGBA_icc", save(noise(rng, "RGBA", 30, 20), "PNG", icc_profile=icc_bytes))
    for o in (3, 6, 8):
        add(f"png_RGB_exif{o}", save(smooth(rng, "RGB", 30, 20), "PNG", exif=exif_with(o)))

    # PNG by hand: every colour type and depth, with and without tRNS
    for ct, depths in ((0, (1, 2, 4, 8, 16)), (2, (8, 16)), (3, (1, 2, 4, 8)), (4, (8, 16)), (6, (8, 16))):
        for depth in depths:
            pal = min(1 << depth, 200) if ct == 3 else 0
            add(f"raw_ct{ct}_d{depth}", raw_png(rng, 29, 19, ct, depth, palette=pal))
            if ct in (0, 2):
                n = 1 if ct == 0 else 3
                value = struct.pack(">" + "H" * n, *[rng.getrandbits(depth) for _ in range(n)])
                add(f"raw_ct{ct}_d{depth}_trns", raw_png(rng, 29, 19, ct, depth, trns=value))
            if ct == 3:
                one = bytes([255] * 2 + [0])  # a single transparent entry, index 2
                add(f"raw_ct3_d{depth}_trns_one", raw_png(rng, 29, 19, 3, depth, palette=pal, trns=one))
                many = bytes(rng.getrandbits(8) for _ in range(min(pal, 5)))
                add(f"raw_ct3_d{depth}_trns_many", raw_png(rng, 29, 19, 3, depth, palette=pal, trns=many))
    add("raw_ct3_d8_short_palette", raw_png(rng, 20, 20, 3, 8, palette=4))
    add("raw_ct3_d8_out_of_palette", raw_png(rng, 20, 20, 3, 8, palette=4, clamp=False))
    add(
        "raw_ct3_d8_out_of_palette_trns",
        raw_png(rng, 20, 20, 3, 8, palette=4, clamp=False, trns=b"\xff" * 9 + b"\x00"),
    )
    # XMP orientation, read when there is no EXIF orientation
    xmp = (
        b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF>'
        b'<rdf:Description tiff:Orientation="6"/></rdf:RDF></x:xmpmeta>'
    )
    add("jpeg_xmp6", save(smooth(rng, "RGB", 41, 27), "JPEG", xmp=xmp))
    add("jpeg_xmp6_exif3", save(smooth(rng, "RGB", 41, 27), "JPEG", xmp=xmp, exif=exif_with(3)))
    itxt = b"XML:com.adobe.xmp\x00\x00\x00\x00\x00" + xmp.replace(b'="6"', b'="8"')
    add("raw_ct2_xmp8", raw_png(rng, 29, 19, 2, 8, extra=[(b"iTXt", itxt)]))
    # a 32-bit BMP whose bit fields carry alpha (BITMAPV4HEADER, BI_BITFIELDS)
    add("bmp_v4_bitfields_alpha", bmp_v4(rng, 23, 13))

    # JPEG
    for mode in ("L", "RGB", "CMYK"):
        add(f"jpeg_{mode}", save(smooth(rng, mode, 41, 27), "JPEG", quality=90))
    add("jpeg_RGB_444", save(smooth(rng, "RGB", 41, 27), "JPEG", quality=95, subsampling=0))
    add("jpeg_RGB_progressive", save(smooth(rng, "RGB", 41, 27), "JPEG", progressive=True))
    add("jpeg_RGB_icc", save(smooth(rng, "RGB", 41, 27), "JPEG", icc_profile=icc_bytes))
    add("jpeg_CMYK_icc", save(smooth(rng, "CMYK", 41, 27), "JPEG", icc_profile=icc_bytes))
    for o in range(1, 9):
        add(f"jpeg_RGB_exif{o}", save(smooth(rng, "RGB", 41, 27), "JPEG", exif=exif_with(o), quality=92))
    add("jpeg_L_exif6", save(smooth(rng, "L", 41, 27), "JPEG", exif=exif_with(6)))

    # WebP
    add("webp_RGB_lossy", save(smooth(rng, "RGB", 40, 26), "WEBP", quality=90))
    add("webp_RGB_lossless", save(noise(rng, "RGB", 40, 26), "WEBP", lossless=True))
    add("webp_RGBA_lossless", save(noise(rng, "RGBA", 40, 26), "WEBP", lossless=True))
    add("webp_RGBA_lossy", save(smooth(rng, "RGBA", 40, 26), "WEBP", quality=90))
    add("webp_RGB_exif6", save(noise(rng, "RGB", 40, 26), "WEBP", lossless=True, exif=exif_with(6)))
    add("webp_RGB_icc", save(noise(rng, "RGB", 40, 26), "WEBP", lossless=True, icc_profile=icc_bytes))
    frames = [noise(rng, "RGB", 24, 18) for _ in range(3)]
    add("webp_animated", save(frames[0], "WEBP", save_all=True, append_images=frames[1:], lossless=True))

    # GIF
    add("gif_P", save(noise(rng, "P", 35, 22), "GIF"))
    add("gif_L", save(noise(rng, "L", 35, 22), "GIF"))
    add("gif_P_trns", save(noise(rng, "P", 35, 22), "GIF", transparency=3))
    gframes = [noise(rng, "P", 26, 18) for _ in range(3)]
    add("gif_animated", save(gframes[0], "GIF", save_all=True, append_images=gframes[1:]))

    # BMP
    for mode in ("1", "L", "P", "RGB", "RGBA"):
        add(f"bmp_{mode}", save(noise(rng, mode, 31, 21), "BMP"))

    # TIFF
    for mode in ("1", "L", "LA", "P", "RGB", "RGBA", "CMYK", "I;16"):
        add(f"tiff_{mode}", save(noise(rng, mode, 27, 17), "TIFF"))
    add("tiff_RGB_exif6", save(noise(rng, "RGB", 27, 17), "TIFF", exif=exif_with(6)))

    # other formats Pillow and the port both read
    add("ppm_RGB", save(noise(rng, "RGB", 25, 15), "PPM"))
    add("pgm_L", save(noise(rng, "L", 25, 15), "PPM"))
    add("ico_RGBA", save(noise(rng, "RGBA", 32, 32), "ICO", sizes=[(32, 32)]))
    add("qoi_RGBA", save(noise(rng, "RGBA", 25, 15), "QOI"))

    # random sizes
    for i in range(6 * k):
        w, h = rng.randint(1, 70), rng.randint(1, 70)
        mode = rng.choice(["L", "LA", "RGB", "RGBA", "P"])
        add(f"rand{i}_png_{mode}_{w}x{h}", save(noise(rng, mode, w, h), "PNG"))
        add(
            f"rand{i}_jpeg_{w}x{h}", save(smooth(rng, "RGB", w, h), "JPEG", exif=exif_with(rng.randint(1, 8)))
        )

    # things that are not images, or broken, or too big
    good = save(noise(rng, "RGB", 30, 20), "PNG")
    jpeg = save(smooth(rng, "RGB", 30, 20), "JPEG")
    add("text", b"not an image")
    add("empty", b"")
    add("png_truncated", good[: len(good) // 2])
    add("png_no_iend", good[:-12])
    add("jpeg_no_eoi", jpeg[:-2])
    add("jpeg_truncated", jpeg[: len(jpeg) // 2])
    tiny_idat = zlib.compress(b"\x00" * 10)
    add("png_bomb", raw_png(rng, 20000, 10000, 2, 8, idat=tiny_idat))
    add("png_huge", raw_png(rng, 12000, 9000, 0, 8, idat=tiny_idat))
    add("png_bad_crc", good[:40] + bytes([good[40] ^ 0xFF]) + good[41:])
    return out


def describe_png(png: bytes) -> dict[str, Any]:
    assert png.startswith(b"\x89PNG\r\n\x1a\n")
    chunks: list[str] = []
    out: dict[str, Any] = {}
    i = 8
    while i < len(png):
        (n,) = struct.unpack(">I", png[i : i + 4])
        kind = png[i + 4 : i + 8].decode()
        data = png[i + 8 : i + 8 + n]
        i += 12 + n
        if kind == "IDAT":
            if chunks and chunks[-1] == "IDAT":
                continue
        elif kind in ("IHDR", "PLTE", "tRNS"):
            out[kind] = data.hex()
        elif kind == "iCCP":
            name, rest = data.split(b"\x00", 1)
            out["iCCP"] = {
                "name": name.decode("latin-1"),
                "sha256": hashlib.sha256(zlib.decompress(rest[1:])).hexdigest(),
            }
        chunks.append(kind)
    out["chunks"] = chunks
    with Image.open(io.BytesIO(png)) as img:
        out["mode"] = img.mode
        out["size"] = list(img.size)
        out["pixels_sha256"] = hashlib.sha256(img.tobytes()).hexdigest()
    return out


def crop_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    for name, raw in images(rng, k):
        try:
            with Image.open(io.BytesIO(raw)) as img:
                img.seek(0)
                w, h = ImageOps.exif_transpose(img).size
        except Exception:
            w, h = 30, 20
        boxes = {
            (0, 0, w, h),
            (w // 3, h // 4, max(1, w // 2), max(1, h // 2)),
            (w - 5, 0, 10, h),
            (0, h - 1, w, 2),
        }
        if w > 4 and h > 6:
            boxes.add((1, 2, w - 3, h - 5))
        for _ in range(2 * k):
            x, y = rng.randint(0, w), rng.randint(0, h)
            boxes.add((x, y, rng.randint(1, max(1, w - x + 2)), rng.randint(1, max(1, h - y + 2))))
        boxes = {b for b in boxes if b[0] >= 0 and b[1] >= 0 and b[2] >= 1 and b[3] >= 1}
        params = [(1, 10**8)]
        if name in ("png_RGB", "jpeg_RGB", "png_bomb", "png_huge"):
            params += [(16, 10**8), (1, 500), (1, 10**9), (1, w * h)]
        for min_side, max_pixels in params:
            for box in sorted(boxes):
                case = {"image": name, "box": list(box), "min_side": min_side, "max_pixels": max_pixels}
                inp = CropInput(image_sha256=SHA, x=box[0], y=box[1], width=box[2], height=box[3])
                try:
                    png = crop_png(raw, inp, min_side=min_side, max_pixels=max_pixels)
                except Exception as exc:
                    # Pillow names the BytesIO it read, by address; the address is masked.
                    message = re.sub(r" at 0x[0-9a-f]+>", ">", str(exc))
                    case["error"] = {"type": type(exc).__name__, "message": message}
                else:
                    case["png"] = describe_png(png)
                cases.append(case)
    return cases


# ---------- runs ----------


async def run_one(case: dict[str, Any], files: dict[str, bytes], tmp: Path) -> dict[str, Any]:
    # The runner hands every key of the manifest's [config], overrides on top.
    ctx = FakeContext(ADAPTER, config={**ADAPTER.meta.config, **(case["config"] or {})})
    shas: dict[str, str] = {}
    for name, mime in case["evidence"]:
        path = tmp / name
        path.write_bytes(files[name])
        shas[name] = ctx.add_evidence(path, mime=mime).ref.sha256
    inp = CropInput.model_validate({**case["box"], "image_sha256": shas.get(case["target"], case["target"])})
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, inp)
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": re.sub(r" at 0x[0-9a-f]+>", ">", str(e))}
    out["image_sha256"] = inp.image_sha256
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["tokens"] = ctx.tokens
    out["captures"] = [
        {
            "sha256_is_blob": c["sha256"] in ctx.blobs,
            "png": describe_png(ctx.blobs[c["sha256"]]),
            **{
                key: c.get(key)
                for key in ("mime", "derived_from", "original_name", "transform", "origin", "source_url")
            },
        }
        for c in ctx.captures
    ]
    return out


def run_cases(rng: random.Random, k: int) -> tuple[dict[str, bytes], list[dict[str, Any]]]:
    files = {
        "frame.png": save(noise(rng, "RGB", 200, 100), "PNG"),
        "photo.jpg": save(smooth(rng, "RGB", 64, 48), "JPEG", exif=exif_with(6)),
        "note.txt": b"not an image",
        "fake.png": b"not really a png",
    }
    cases: list[dict[str, Any]] = []

    def add(
        target: str, box: tuple[int, int, int, int], evidence: list[tuple[str, str]], config: Any = None
    ) -> None:
        x, y, w, h = box
        cases.append(
            {
                "target": target,
                "box": {"x": x, "y": y, "width": w, "height": h},
                "evidence": evidence,
                "config": config,
            }
        )

    ev = [
        ("frame.png", "image/png"),
        ("photo.jpg", "image/jpeg"),
        ("note.txt", "text/plain"),
        ("fake.png", "image/png"),
    ]
    add("frame.png", (100, 10, 60, 40), ev)
    add("frame.png", (0, 0, 200, 100), ev)
    add("frame.png", (150, 0, 60, 40), ev)
    add("frame.png", (0, 0, 10, 40), ev)
    add("frame.png", (0, 0, 10, 40), ev, {"min_side": 4})
    add("frame.png", (0, 0, 10, 40), ev, {"min_side": "4", "max_pixels": 10**8})
    add("frame.png", (0, 0, 20, 20), ev, {"max_pixels": 1000})
    add("frame.png", (0, 0, 20, 20), ev, {"max_pixels": 20000.0})
    add("frame.png", (0, 0, 20, 20), ev, {"min_side": 2.9})
    add("photo.jpg", (0, 0, 48, 64), ev)
    add("photo.jpg", (0, 0, 64, 48), ev)
    add("note.txt", (0, 0, 20, 20), ev)
    add("fake.png", (0, 0, 20, 20), ev)
    add("frame.png", (0, 0, 20, 20), [("frame.png", "image/")])
    add("frame.png", (0, 0, 20, 20), [("frame.png", "Image/png")])
    add("a" * 64, (0, 0, 20, 20), ev)
    add("frame.png", (0, 0, 20, 20), [("frame.png", "image/svg+xml")])
    for _ in range(10 * k):
        x, y = rng.randint(0, 210), rng.randint(0, 110)
        add(
            rng.choice(["frame.png", "photo.jpg"]),
            (x, y, rng.randint(1, 80), rng.randint(1, 80)),
            ev,
            rng.choice([None, {"min_side": rng.randint(1, 30)}]),
        )
    return files, cases


async def build_runs(rng: random.Random, k: int) -> dict[str, Any]:
    files, cases = run_cases(rng, k)
    with tempfile.TemporaryDirectory() as tmp:
        runs = [await run_one(c, files, Path(tmp)) for c in cases]
    return {"files": {name: base64.b64encode(raw).decode() for name, raw in files.items()}, "runs": runs}


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = {"schema": CropInput.model_json_schema(), "cases": [verdict(raw) for raw in input_cases(rng, k)]}
    rng = random.Random(seed + 1)  # noqa: S311
    imgs = images(random.Random(seed + 1), k)  # noqa: S311
    crops = {
        "images": {name: base64.b64encode(raw).decode() for name, raw in imgs},
        "cases": crop_cases(rng, k),
    }
    runs = asyncio.run(build_runs(random.Random(seed + 2), k))  # noqa: S311
    return {"inputs.json": dump(inputs), "crops.json": dump(crops), "runs.json": dump(runs)}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=5)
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
