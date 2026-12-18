"""Parity fixtures for the `heimdall-imaging` crate (ADR-0043), written by the Python reference code.

The Rust tests in `crates/heimdall-imaging/tests/parity.rs` read what this writes and must agree with
it. Run it from the repository root whenever the Python reference or the case list changes:

    PYTHONPATH=backend uv run --no-project --python 3.13 --with pillow==12.3.0 --with numpy==2.5.3 \
        --with pydantic==2.13.5 --with pydantic-settings==2.15.0 --with structlog \
        python scripts/rust_parity/imaging_fixtures.py

Every image here is drawn by this script from a fixed seed (noise, gradients, shapes), so a rerun
writes the same files. They cover the modes and formats evidence arrives in: RGB, grey, grey with
alpha, RGBA, palette with and without transparency, 1-bit and 16-bit grey; PNG, JPEG (baseline,
progressive, grey, 4:4:4 and 4:2:0, with EXIF orientation), GIF (still and animated), WebP (lossy and
lossless), BMP and TIFF; and what Pillow can't read.
"""

from __future__ import annotations

import hashlib
import io
import json
import math
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

import numpy as np
from PIL import Image, ImageOps

from heimdall.ai.images import prepare_image
from heimdall.core import imaging, solar, tilemath
from heimdall.core.errors import InvalidInput

OUT = Path(__file__).resolve().parents[2] / "crates" / "heimdall-imaging" / "tests" / "fixtures"
IMAGES = OUT / "images"
RNG = np.random.default_rng(20261218)


# --- images -------------------------------------------------------------------------------------


def smooth(w: int, h: int, channels: int = 3, cells: int = 6) -> np.ndarray:
    """Photo-like content: random colour cells blown up with bicubic, plus a little grain."""
    small = RNG.integers(0, 256, size=(cells, cells, channels), dtype=np.uint8)
    mode = "RGB" if channels == 3 else "RGBA" if channels == 4 else "L"
    arr = small if channels > 1 else small[:, :, 0]
    big = np.asarray(Image.fromarray(arr, mode).resize((w, h), Image.Resampling.BICUBIC), dtype=np.int16)
    grain = RNG.integers(-12, 13, size=big.shape, dtype=np.int16)
    return np.clip(big + grain, 0, 255).astype(np.uint8)


def gradient(w: int, h: int) -> np.ndarray:
    x = np.linspace(0, 255, w)[None, :]
    y = np.linspace(0, 255, h)[:, None]
    return np.stack([np.broadcast_to(x, (h, w)), np.broadcast_to(y, (h, w)), (x + y) / 2], axis=2).astype(np.uint8)


def shapes(w: int, h: int) -> Image.Image:
    img = Image.fromarray(smooth(w, h, cells=3))
    for _ in range(6):
        x0, y0 = int(RNG.integers(0, w)), int(RNG.integers(0, h))
        x1, y1 = x0 + int(RNG.integers(5, w // 2)), y0 + int(RNG.integers(5, h // 2))
        colour = tuple(int(c) for c in RNG.integers(0, 256, size=3))
        img.paste(colour, (x0, y0, min(x1, w), min(y1, h)))
    return img


def save(img: Image.Image, name: str, **params: Any) -> bytes:
    out = io.BytesIO()
    fmt = {"jpg": "JPEG", "png": "PNG", "gif": "GIF", "webp": "WEBP", "bmp": "BMP", "tif": "TIFF"}[
        name.rsplit(".", 1)[1]
    ]
    img.save(out, format=fmt, **params)
    data = out.getvalue()
    (IMAGES / name).write_bytes(data)
    return data


def exif(orientation: int) -> bytes:
    e = Image.Exif()
    e[0x0110] = "MadeUpPhone 1"  # Model
    e[0x0112] = orientation
    return e.tobytes()


def write_images() -> list[str]:
    IMAGES.mkdir(parents=True, exist_ok=True)
    for old in IMAGES.iterdir():
        old.unlink()
    rgb = lambda w, h, **k: Image.fromarray(smooth(w, h, **k))  # noqa: E731

    save(rgb(200, 150), "rgb_200x150.png")
    save(rgb(31, 47), "rgb_31x47_upscaled.png")
    save(rgb(1000, 20), "rgb_1000x20_wide.png")
    save(rgb(20, 700), "rgb_20x700_tall.png")
    save(rgb(32, 32), "rgb_32x32_exact.png")
    save(rgb(1, 1), "rgb_1x1.png")
    save(rgb(320, 240, cells=12), "rgb_320x240_busy.png")
    save(Image.fromarray(gradient(256, 128)), "gradient_256x128.png")
    save(shapes(240, 180), "shapes_240x180.png")
    save(Image.new("RGB", (64, 48), (90, 140, 200)), "solid_64x48.png")
    checker = np.indices((96, 96)).sum(axis=0) // 8 % 2 * 255
    save(Image.fromarray(checker.astype(np.uint8), "L"), "checker_96.png")
    half = Image.new("RGB", (400, 200), (200, 30, 30))
    half.paste((30, 30, 200), (0, 0, 200, 200))
    save(half, "two_blocks_400x200.png")
    save(half, "two_blocks_400x200.jpg", quality=75)
    save(Image.fromarray(smooth(150, 100, channels=1), "L"), "grey_150x100.png")
    save(Image.fromarray(smooth(150, 100, channels=1), "L").convert("LA"), "grey_alpha_150x100.png")
    rgba = smooth(180, 120, channels=4)
    rgba[:, :60, 3] = 0  # a transparent band whose colour still counts for the grey value
    save(Image.fromarray(rgba, "RGBA"), "rgba_180x120.png")
    tall = smooth(40, 600, channels=4)
    tall[..., 3] = RNG.integers(0, 256, size=(600, 40), dtype=np.uint8)  # strong shrink, varied alpha
    save(Image.fromarray(tall, "RGBA"), "rgba_40x600_tall.png")
    pal = rgb(160, 120).quantize(colors=32, dither=Image.Dither.NONE)
    save(pal, "palette_160x120.png")
    pal_t = pal.copy()
    pal_t.info["transparency"] = 3
    save(pal_t, "palette_transparent_160x120.png", transparency=3)
    save(Image.fromarray(smooth(100, 80, channels=1), "L").convert("1"), "bilevel_100x80.png")
    deep = (smooth(90, 70, channels=1).astype(np.uint16) * 257 // 3).astype(np.uint16)
    save(Image.fromarray(deep), "grey16_90x70.png")
    low = (smooth(90, 70, channels=1).astype(np.uint16)).astype(np.uint16)  # 16-bit, all under 256
    save(Image.fromarray(low), "grey16_low_90x70.png")

    photo = rgb(300, 200, cells=10)
    save(photo, "photo_q75.jpg", quality=75)
    save(photo, "photo_q95_444.jpg", quality=95, subsampling=0)
    save(photo, "photo_q90_420.jpg", quality=90, subsampling=2)
    save(photo, "photo_progressive.jpg", quality=85, progressive=True)
    save(rgb(257, 193, cells=9), "photo_odd_257x193.jpg", quality=80)
    save(rgb(640, 480, cells=16), "photo_640x480.jpg", quality=88)
    save(Image.fromarray(smooth(120, 90, channels=1), "L"), "grey_120x90.jpg", quality=85)
    for orientation in (3, 6, 8):
        save(photo, f"photo_orientation{orientation}.jpg", quality=85, exif=exif(orientation))
    save(rgb(120, 80), "orientation6_120x80.png", exif=exif(6))

    save(pal, "still_160x120.gif")
    frames = [rgb(80, 60).quantize(colors=16) for _ in range(2)]
    save(frames[0], "animated_80x60.gif", save_all=True, append_images=frames[1:], duration=100, loop=0)
    save(pal_t, "transparent_160x120.gif", transparency=3)
    save(photo, "photo_lossy.webp", quality=80)
    save(photo, "photo_lossless.webp", lossless=True)
    save(Image.fromarray(rgba, "RGBA"), "rgba_lossless.webp", lossless=True)
    save(rgb(130, 90), "rgb_130x90.bmp")
    save(rgb(130, 90), "rgb_130x90.tif")

    (IMAGES / "not_an_image.bin").write_bytes(b"plain text, not a picture\n")
    (IMAGES / "drawing.svg").write_bytes(
        b'<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>'
    )
    whole = (IMAGES / "rgb_200x150.png").read_bytes()
    (IMAGES / "truncated.png").write_bytes(whole[: len(whole) // 2])
    jpeg = (IMAGES / "photo_q75.jpg").read_bytes()
    (IMAGES / "truncated.jpg").write_bytes(jpeg[: len(jpeg) // 2])
    (IMAGES / "no_end_marker.jpg").write_bytes(jpeg[:-2])
    (IMAGES / "trailing_bytes.jpg").write_bytes(jpeg + b"trailing bytes")
    return sorted(p.name for p in IMAGES.iterdir())


# --- fixtures -----------------------------------------------------------------------------------


def phash_fixture(names: list[str]) -> dict[str, Any]:
    hashes = {name: imaging.phash_or_none((IMAGES / name).read_bytes()) for name in names}
    # The 32x32 grey picture the DCT reads: decode, grey and Lanczos resize must agree pixel for pixel.
    grey32 = {}
    for name, value in hashes.items():
        if value is not None:
            with Image.open(IMAGES / name) as img:
                grey = img.convert("L").resize((imaging.SAMPLE, imaging.SAMPLE), Image.Resampling.LANCZOS)
                grey32[name] = list(grey.tobytes())
    found = sorted(h for h in hashes.values() if h)
    pairs = [[a, b, imaging.distance(a, b)] for i, a in enumerate(found) for b in found[i + 1 :]][:200]
    extra = ["0000000000000000", "ffffffffffffffff", "8000000000000001", "0123456789abcdef"]
    pairs += [[a, b, imaging.distance(a, b)] for a in extra for b in extra]
    return {"phash": hashes, "grey32": grey32, "distance": pairs}


def solar_fixture() -> dict[str, Any]:
    cases = []
    start = datetime(1950, 1, 1, tzinfo=UTC)
    for _ in range(400):
        when = start + timedelta(seconds=float(RNG.uniform(0, 100 * 365.25 * 86400)))
        when = when.replace(microsecond=int(RNG.integers(0, 1_000_000)))
        lat, lon = float(RNG.uniform(-90, 90)), float(RNG.uniform(-180, 180))
        unix = solar.unix_seconds(when)
        sub_lat, sub_lon = solar.subsolar_points(np.array([unix], dtype=np.float64))
        az, el = solar.sun_position(lat, lon, when)
        cases.append(
            {
                "lat": lat,
                "lon": lon,
                "time": when.isoformat(),
                "unix": unix,
                "sub_lat": float(sub_lat[0]),
                "sub_lon": float(sub_lon[0]),
                "azimuth": az,
                "elevation": el,
            }
        )
    # poles, the antimeridian, the zenith and the epoch itself
    for lat, lon, when in [
        (90.0, 0.0, "2024-06-21T12:00:00+00:00"),
        (-90.0, 0.0, "2024-06-21T12:00:00+00:00"),
        (0.0, 180.0, "2000-01-01T12:00:00+00:00"),
        (0.0, -180.0, "2000-01-01T12:00:00+00:00"),
        (23.44, 0.0, "2024-06-20T12:00:00+00:00"),
        (0.0, 0.0, "1970-01-01T00:00:00+00:00"),
        (45.0, 7.0, "2024-03-31T03:30:00+02:00"),
    ]:
        t = datetime.fromisoformat(when)
        unix = solar.unix_seconds(t)
        sub_lat, sub_lon = solar.subsolar_points(np.array([unix], dtype=np.float64))
        az, el = solar.sun_position(lat, lon, t)
        cases.append(
            {
                "lat": lat,
                "lon": lon,
                "time": when,
                "unix": unix,
                "sub_lat": float(sub_lat[0]),
                "sub_lon": float(sub_lon[0]),
                "azimuth": az,
                "elevation": el,
            }
        )
    naive = datetime(2024, 6, 20, 12, 0, 0, 250_000)
    return {"cases": cases, "naive": {"time": naive.isoformat(), "unix": solar.unix_seconds(naive)}}


def tilemath_fixture() -> dict[str, Any]:
    points = []
    for _ in range(300):
        lon, lat = float(RNG.uniform(-200, 200)), float(RNG.uniform(-95, 95))
        z = int(RNG.integers(0, 25))
        points.append(
            {
                "lon": lon,
                "lat": lat,
                "z": z,
                "tile": list(tilemath.lonlat_to_tile(lon, lat, z)),
                "pixel": list(tilemath.lonlat_to_pixel(lon, lat, z)),
                "pixel512": list(tilemath.lonlat_to_pixel(lon, lat, z, 512)),
            }
        )
    for lon, lat, z in [(-180.0, 85.06, 3), (180.0, -85.06, 3), (0.0, 0.0, 0), (180.0, 0.0, 24), (-180.0, -90.0, 24)]:
        points.append(
            {
                "lon": lon,
                "lat": lat,
                "z": z,
                "tile": list(tilemath.lonlat_to_tile(lon, lat, z)),
                "pixel": list(tilemath.lonlat_to_pixel(lon, lat, z)),
                "pixel512": list(tilemath.lonlat_to_pixel(lon, lat, z, 512)),
            }
        )
    bounds = []
    for _ in range(200):
        z = int(RNG.integers(0, 25))
        x, y = int(RNG.integers(0, 1 << z)), int(RNG.integers(0, 1 << z))
        b = tilemath.tile_bounds(z, x, y)
        bounds.append({"z": z, "x": x, "y": y, "bounds": [b.west, b.south, b.east, b.north]})
    boxes = []
    for text in ["13.3,52.45,13.5,52.55", "177.0,-19.0,-178.0,-16.0", "-180,-85,180,85", "-10,-10,10,10"]:
        box = tilemath.BBox.parse(text)
        for z in (0, 3, 6, 10):
            if tilemath.tile_count(box, z) <= 300:
                boxes.append(
                    {
                        "bbox": text,
                        "z": z,
                        "count": tilemath.tile_count(box, z),
                        "tiles": [list(t) for t in tilemath.tiles_in_bbox(box, z)],
                    }
                )
    parse = []
    for text in [
        "13.3,52.45,13.5,52.55",
        " 13.3 , 52.45,13.5 ,52.55 ",
        "1e1,2,3e1,4",
        "1_0,2,3_0.5,4",
        "+1,-2,.5,4.",
        "1,2,3",
        "1,2,3,4,5",
        "a,b,c,d",
        "0,10,1,5",
        "0,0,200,1",
        "0,5,1,5",
        "nan,0,1,1",
        "inf,0,1,1",
        "0,-91,1,1",
        "",
        "1__0,2,3,4",
        "_1,2,3,4",
        "180,-90,-180,90",
    ]:
        try:
            b = tilemath.BBox.parse(text)
            parse.append({"text": text, "ok": [b.west, b.south, b.east, b.north]})
        except ValueError as exc:
            parse.append({"text": text, "error": str(exc)})
    valid = [
        [z, x, y, tilemath.valid_tile(z, x, y)]
        for z, x, y in [(0, 0, 0), (3, 7, 7), (3, 8, 0), (3, 0, 8), (-1, 0, 0), (24, 0, 0), (25, 0, 0), (2, -1, 0)]
    ]
    return {"max_lat": tilemath.MAX_LAT, "points": points, "bounds": bounds, "boxes": boxes, "parse": parse, "valid": valid}


def pixels_before_encoding(raw: bytes, max_edge: int) -> Image.Image:
    """The picture `prepare_image` encodes, made by the same Pillow calls: the bytes of a JPEG depend
    on the encoder, so the Rust side is compared with what went into it."""
    with Image.open(io.BytesIO(raw)) as src:
        src.seek(0)
        upright = ImageOps.exif_transpose(src)
        alpha = upright.mode in ("RGBA", "LA", "PA") or (upright.mode == "P" and "transparency" in upright.info)
        pixels = upright.convert("RGBA" if alpha else "RGB")
    pixels.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
    return pixels


def grid(img: Image.Image) -> list[int]:
    """Mean of each band over an up-to-8x8 grid of the picture, cells split at floor(i*w/n)."""
    arr = np.asarray(img, dtype=np.float64)
    h, w = arr.shape[:2]
    nx, ny = min(8, w), min(8, h)
    out = []
    for gy in range(ny):
        for gx in range(nx):
            cell = arr[gy * h // ny : (gy + 1) * h // ny, gx * w // nx : (gx + 1) * w // nx]
            out += [round(float(v)) for v in cell.reshape(-1, arr.shape[2]).mean(axis=0)]
    return out


def prepare_fixture(names: list[str]) -> dict[str, Any]:
    images = []
    for name in names:
        raw = (IMAGES / name).read_bytes()
        for max_edge in (1568, 100):
            try:
                part = prepare_image(raw, label="  crop \n C3 ", max_edge=max_edge)
            except InvalidInput as exc:
                images.append({"file": name, "max_edge": max_edge, "error": str(exc)})
                continue
            before = pixels_before_encoding(raw, max_edge)
            assert before.size == (part.width, part.height)
            images.append(
                {
                    "file": name,
                    "max_edge": max_edge,
                    "label": part.label,
                    "media_type": part.media_type,
                    "width": part.width,
                    "height": part.height,
                    "pixels_sha256": hashlib.sha256(before.tobytes()).hexdigest(),
                    "pixels_mode": before.mode,
                    "grid": grid(before),
                }
            )
    sizes = []
    for _ in range(300):
        w, h = int(RNG.integers(1, 6000)), int(RNG.integers(1, 6000))
        max_edge = int(RNG.choice([64, 100, 512, 1000, 1568, 2048]))
        if w * h > 4_000_000:
            w, h = max(1, w // 4), max(1, h // 4)
        img = Image.new("L", (w, h))
        img.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
        sizes.append([w, h, max_edge, img.width, img.height])
    for w, h, max_edge in [(3000, 1000, 1000), (1000, 3000, 1000), (1569, 1, 1568), (1, 99999, 64), (999, 1000, 1000)]:
        img = Image.new("L", (w, h))
        img.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
        sizes.append([w, h, max_edge, img.width, img.height])
    labels = []
    for label in ["subject", "  crop \n C3 ", "\t", "x" * 250, "über  straße", "a\u00a0b\u2003c"]:
        try:
            labels.append([label, prepare_image((IMAGES / "rgb_32x32_exact.png").read_bytes(), label=label).label])
        except InvalidInput as exc:
            labels.append([label, None, str(exc)])
    return {"images": images, "sizes": sizes, "labels": labels}


def write(name: str, value: Any) -> None:
    text = json.dumps(value, indent=1, ensure_ascii=False, sort_keys=True) + "\n"
    (OUT / name).write_text(text, encoding="utf-8")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    names = write_images()
    write("phash.json", phash_fixture(names))
    write("solar.json", solar_fixture())
    write("tilemath.json", tilemath_fixture())
    write("prepare.json", prepare_fixture(names))
    assert math.isfinite(tilemath.MAX_LAT)


if __name__ == "__main__":
    main()
