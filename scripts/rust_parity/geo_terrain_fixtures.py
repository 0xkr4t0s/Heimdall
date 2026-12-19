"""Parity fixtures for the `heimdall-adapter-geo-terrain` crate (card A16, ADR-0043), written by the
Python reference adapter `heimdall/adapters/geo_terrain/`, numpy and Pillow.

The Rust tests in `adapters/heimdall-adapter-geo-terrain/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/geo_terrain_fixtures.py

The test kit imports most of the backend (`apt-get install libicu-dev pkg-config libmagic-dev`).

numpy computes `arcsin`, `arctan2`, `arcsinh`, `tan` and `log` with its own AVX-512 kernels where
the CPU has them, which differ from the C library's in the last bit; the Rust port calls the C
library (glibc). So this script turns numpy's AVX-512 kernels off (`NPY_DISABLE_CPU_FEATURES`, by
restarting itself) and the fixtures hold the C library's results on every machine.

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `GEO_TERRAIN_PARITY_DIR` at
DIR to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes, in the crate's `tests/fixtures/`:
- `inputs.json`: `TerrainInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `geometry.json`: the pure functions of `skyline.py` on their own: `world_fraction`,
  `ray_distances`, `azimuth_grid`, `rays`, `plan_zoom`, `trace_angles`, `fit_trace` on skylines
  made from a formula, and `decode_tile` on tiles made here (base64). Arrays are given as the
  SHA-256 of their little-endian bytes, with a few values for reading a failure.
- `runs.json`: runs of the adapter on `FakeContext` over synthetic elevation tiles (made from a
  named height function the Rust test computes the same way): the summary or the error, results,
  progress, rate tokens, tile requests and the capture's keyword arguments. A PNG's compressed
  bytes depend on the zlib build, so the rendered view is given by its size and the SHA-256 of
  its decoded RGB pixels; the evidence's SHA-256 is masked.

And the crate's `data/axis_labels.json`: the masks Pillow's default font (FreeType, basic layout)
gives each azimuth label of the view's scale, at each sub-pixel start, which the port draws as
`ImageDraw.text` does.
"""

from __future__ import annotations

import os
import sys

_AVX512 = "AVX512F AVX512CD AVX512_SKX AVX512_CLX AVX512_CNL AVX512_ICL AVX512_SPR AVX512_KNL AVX512_KNM X86_V4"


def _restart_without_avx512() -> None:
    if os.environ.get("NPY_DISABLE_CPU_FEATURES"):
        return
    import numpy as np

    found = np._core._multiarray_umath.__cpu_features__  # type: ignore[attr-defined]
    off = [f for f in _AVX512.split() if found.get(f)]
    if off:
        os.environ["NPY_DISABLE_CPU_FEATURES"] = " ".join(off)
        os.execv(sys.executable, [sys.executable, *sys.argv])


_restart_without_avx512()

import argparse  # noqa: E402
import asyncio  # noqa: E402
import base64  # noqa: E402
import hashlib  # noqa: E402
import io  # noqa: E402
import json  # noqa: E402
import math  # noqa: E402
import random  # noqa: E402
from collections.abc import Callable  # noqa: E402
from datetime import UTC, datetime  # noqa: E402
from pathlib import Path  # noqa: E402
from typing import Any  # noqa: E402

import numpy as np  # noqa: E402
import PIL  # noqa: E402
from PIL import Image, ImageFont, features  # noqa: E402
from pydantic import ValidationError  # noqa: E402

from heimdall.adapters.base import MapTile  # noqa: E402
from heimdall.adapters.geo_terrain import ADAPTER  # noqa: E402
from heimdall.adapters.geo_terrain import skyline as sk  # noqa: E402
from heimdall.adapters.geo_terrain.adapter import TerrainInput  # noqa: E402
from heimdall.adapters.testing import FakeContext  # noqa: E402
from heimdall.core.errors import AdapterError  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-geo-terrain"
OUT = CRATE / "tests" / "fixtures"
LABELS = CRATE / "data" / "axis_labels.json"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def arr_sha(a: Any) -> str:
    a = np.ascontiguousarray(a)
    if a.dtype.kind == "f":
        a = a.astype("<f8") if a.dtype.itemsize == 8 else a.astype("<f4")
    elif a.dtype.kind in "iu":
        a = a.astype("<i8")
    return hashlib.sha256(a.tobytes()).hexdigest()


def arr(a: Any) -> dict[str, Any]:
    """An array as its shape, the SHA-256 of its bytes and a few values."""
    a = np.asarray(a)
    flat = a.ravel()
    picks = sorted({0, len(flat) // 3, len(flat) // 2, len(flat) - 1}) if len(flat) else []
    return {
        "shape": list(a.shape),
        "sha256": arr_sha(a),
        "samples": [[i, float(flat[i])] for i in picks],
    }


def error_of(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, AdapterError):
        return {"class": type(exc).__name__, "message": str(exc)}
    return {"class": "InternalError", "message": f"{type(exc).__name__}: {exc}"}


# ---------- inputs ----------

GOOD_VP = {"latitude": 46.3, "longitude": 8.0}
FLOATS: list[Any] = [0, 1, -1, 5, 2.5, -85, 85, 85.5, -85.5, 180, -180, 181, 359.9, 360, 0.1, 20, 400, 401,
                     10_000, 10_001, 0.5, 0.51, "3", " 4.5 ", "1_0", "abc", "", "inf", "-inf", "nan", True,
                     False, None, [], {}, 1e308, -0.0]  # fmt: skip
TRACES: list[Any] = [
    [[0.1, 0.2], [0.5, 0.3], [0.9, 0.25]],
    [[0.1, 0.2], [0.5, 0.3]],
    [[0.1, 0.2], [0.5], [0.9, 0.25]],
    [[0.1, 0.2], [0.5, 0.3, 0.4], [0.9, 0.25]],
    [[0.1, 0.2], "ab", [0.9, 0.25]],
    [[0.1, 0.2], [0.5, "x"], [0.9, 0.25]],
    [[0, 0], [1, 1], ["0.5", True]],
    [[0.1, 0.2]] * 2001,
    [[0.1, 0.2]] * 2000,
    "trace",
    {},
    None,
    [],
]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    base: dict[str, Any] = {"viewpoints": [GOOD_VP]}
    cases: list[Any] = [base, {}, [], "x", None, 5, {**base, "extra": 1}, {"viewpoints": []},
                        {"viewpoints": "a"}, {"viewpoints": [None]}, {"viewpoints": [5, {}]},
                        {"viewpoints": [{"latitude": 1}]}, {"viewpoints": [GOOD_VP] * 9}]  # fmt: skip
    for field in ("latitude", "longitude", "heading"):
        for value in FLOATS:
            cases.append({"viewpoints": [{**GOOD_VP, field: value}]})
    for label in ["x" * 120, "x" * 121, "é" * 120, 5, None, ""]:
        cases.append({"viewpoints": [{**GOOD_VP, "label": label}]})
    for field in ("fov", "eye_height_m", "max_distance_km", "aspect", "heading_tolerance", "fov_tolerance"):
        for value in FLOATS:
            cases.append({**base, field: value})
    for trace in TRACES:
        cases.append({**base, "trace": trace})
    for value in [True, False, 0, 1, 2, 0.0, 1.5, "yes", "off", "maybe", None, [], 1e19]:
        cases.append({**base, "floor_at_sea_level": value})
    for value in ["dem", "", None, 5, []]:
        cases.append({**base, "source": value})
    fields = ["fov", "eye_height_m", "max_distance_km", "aspect", "heading_tolerance", "fov_tolerance"]
    for _ in range(60 * k):
        raw: dict[str, Any] = {}
        if rng.random() < 0.9:
            vps = []
            for _ in range(rng.choice([0, 1, 1, 2, 3])):
                vp = {f: rng.choice(FLOATS) for f in ("latitude", "longitude", "heading") if rng.random() < 0.8}
                vps.append(vp if rng.random() < 0.95 else rng.choice(FLOATS))
            raw["viewpoints"] = vps
        for f in fields:
            if rng.random() < 0.3:
                raw[f] = rng.choice(FLOATS)
        if rng.random() < 0.2:
            raw["trace"] = rng.choice(TRACES[:7])
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = TerrainInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- synthetic elevation tiles (the Rust test computes the same heights) ----------

M_PER_DEG = math.pi * sk.EARTH_RADIUS_M / 180.0
PEAKS = [  # lat, lon, height m, width m: the invented range of the Python tests
    (46.42, 7.92, 2600, 2500),
    (46.45, 8.02, 3400, 1800),
    (46.41, 8.11, 2900, 3000),
    (46.47, 8.20, 3800, 2200),
    (46.36, 7.80, 2200, 2000),
    (46.39, 8.27, 2500, 1500),
    (46.20, 8.05, 1900, 3500),
    (46.24, 7.85, 3100, 2000),
    (46.17, 8.22, 2700, 2600),
]

Heights = Callable[[np.ndarray, np.ndarray], np.ndarray]


def height_fn(spec: dict[str, Any]) -> Heights:
    """The named height functions; `adapters/.../tests/common/mod.rs` has the same ones."""
    kind = spec["kind"]
    if kind == "plateau":
        edge, height = spec["edge_lat"], spec["height"]
        return lambda lat, _lon: np.where(lat >= edge, height, 0.0)
    if kind == "massif":

        def massif(lat: np.ndarray, lon: np.ndarray) -> np.ndarray:
            out = np.full(np.broadcast(lat, lon).shape, 400.0)
            for plat, plon, height, width in PEAKS:
                north = (lat - plat) * M_PER_DEG
                east = (lon - plon) * M_PER_DEG * math.cos(math.radians(plat))
                out = out + height * np.exp(-(north**2 + east**2) / (2 * width**2))
            return out

        return massif
    if kind == "ridge":

        def ridge(lat: np.ndarray, lon: np.ndarray) -> np.ndarray:
            east_m = ((lon + 179.9 + 180) % 360 - 180) * 77_000
            return 1500.0 * np.exp(-((east_m / 1500.0) ** 2)) + 0 * lat

        return ridge
    if kind == "waves":
        a, f, g, base = spec["a"], spec["f"], spec["g"], spec["base"]
        return lambda lat, lon: base + a * np.sin(lat * f) * np.cos(lon * g)
    if kind == "flat":
        return lambda lat, lon: 0 * lat + 0 * lon + spec.get("height", 0.0)
    raise ValueError(kind)


_PNG: dict[tuple[str, int, int, int], bytes] = {}


def tile_png(spec: dict[str, Any], z: int, x: int, y: int) -> bytes:
    key = (json.dumps(spec, sort_keys=True), z, x, y)
    data = _PNG.get(key)
    if data is None:
        n = 1 << z
        fx = (x + (np.arange(256) + 0.5) / 256) / n
        fy = (y + (np.arange(256) + 0.5) / 256) / n
        lon = fx * 360.0 - 180.0
        lat = np.degrees(np.arctan(np.sinh(math.pi * (1 - 2 * fy))))
        grid = height_fn(spec)(lat[:, None] + 0 * lon[None, :], lon[None, :] + 0 * lat[:, None])
        data = _PNG[key] = sk.encode_terrarium(grid)
    return data


FETCHED = datetime(2026, 12, 18, 9, 30, 15, 250000, tzinfo=UTC)


def synthetic(
    spec: dict[str, Any], *, encoding: str = "terrarium", missing: list[list[int]] | None = None
) -> Callable[[str | None, int, int, int], MapTile | None]:
    gone = {tuple(m) for m in missing or []}

    def get(source: str | None, z: int, x: int, y: int) -> MapTile | None:
        if (z, x, y) in gone:
            return None
        return MapTile(
            source=source or "terrain",
            z=z,
            x=x,
            y=y,
            data=tile_png(spec, z, x, y),
            mime="image/png",
            encoding=encoding,
            url=f"https://dem.example.org/{z}/{x}/{y}.png",
            fetched_at=FETCHED,
        )

    return get


def pixels_sha(png: bytes) -> dict[str, Any]:
    with Image.open(io.BytesIO(png)) as img:
        rgb = img.convert("RGB")
        return {"size": list(rgb.size), "pixels_sha256": hashlib.sha256(rgb.tobytes()).hexdigest()}


# ---------- geometry ----------


def geometry(rng: random.Random, k: int) -> dict[str, Any]:
    out: dict[str, Any] = {}

    lats = [0.0, 46.3, -46.3, 85.0, -85.0, 85.06, -89.9, 90.0, 1e-9, 12.345678]
    lons = [0.0, 8.0, 179.9, -179.9, 180.0, -180.0, 360.5, -0.0, 123.456]
    for _ in range(40 * k):
        lats.append(rng.uniform(-90, 90))
        lons.append(rng.uniform(-200, 200))
    pairs = [(la, lo) for la in lats[:10] for lo in lons[:9]] + list(zip(lats[10:], lons[9:], strict=False))
    la = np.asarray([p[0] for p in pairs])
    lo = np.asarray([p[1] for p in pairs])
    fx, fy = sk.world_fraction(la, lo)
    out["world_fraction"] = [[a, b, float(x), float(y)] for a, b, x, y in zip(la, lo, fx, fy, strict=True)]

    out["ray_distances"] = []
    for m in [80.0, 81.0, 1000.0, 5000.0, 25_000.0, 60_000.0, 123_456.7, 400_000.0, 50.0] + [
        rng.uniform(1000, 400_000) for _ in range(5 * k)
    ]:
        d = sk.ray_distances(m)
        out["ray_distances"].append({"max_m": m, "len": len(d), "values": arr(d)})

    out["azimuth_grid"] = []
    for start, span, count in [(0.0, 360.0, 2048), (340.0, 60.0, 1200), (355.5, 90.0, 1800), (0.0, 5.0, 256)] + [
        (rng.uniform(0, 360), rng.uniform(5, 360), rng.randint(256, 2048)) for _ in range(5 * k)
    ]:
        out["azimuth_grid"].append({"start": start, "span": span, "count": count,
                                    "values": arr(sk.azimuth_grid(start, span, count))})  # fmt: skip

    out["rays"] = []
    out["plan_zoom"] = []
    ray_cases = [
        (46.3, 8.0, 340.0, 60.0, 1200, 25.0, 14, 7, 64),
        (46.3, 8.0, 0.0, 360.0, 2048, 40.0, 14, 7, 64),
        (46.0, 179.9, 70.0, 40.0, 800, 30.0, 14, 7, 64),
        (46.3, 8.0, 0.0, 360.0, 2048, 150.0, 14, 11, 4),
        (-33.9, 18.4, 100.0, 90.0, 1800, 60.0, 14, 7, 64),
        (84.9, -30.0, 0.0, 360.0, 2048, 200.0, 14, 7, 64),
        (0.0, 0.0, 10.0, 20.0, 400, 5.0, 12, 7, 16),
    ]
    for _ in range(4 * k):
        span = rng.choice([360.0, rng.uniform(5, 200)])
        ray_cases.append((rng.uniform(-85, 85), rng.uniform(-180, 180), rng.uniform(0, 360), span,
                          max(256, min(2048, round(span / 0.05))), rng.uniform(1, 200), 14, 7, 64))  # fmt: skip
    for lat, lon, start, span, count, km, max_zoom, min_zoom, max_tiles in ray_cases:
        az = sk.azimuth_grid(start, span, count)
        dist = sk.ray_distances(km * 1000.0)
        r = sk.rays(lat, lon, az, dist)
        case = {"lat": lat, "lon": lon, "start": start, "span": span, "count": count, "max_m": km * 1000.0}
        out["rays"].append({**case, "fx": arr(r.fx), "fy": arr(r.fy), "origin": list(r.origin)})
        plan = {**case, "max_zoom": max_zoom, "min_zoom": min_zoom, "max_tiles": max_tiles}
        try:
            z, need = sk.plan_zoom(r, max_zoom=max_zoom, min_zoom=min_zoom, max_tiles=max_tiles)
            plan["ok"] = {"zoom": z, "tiles": sorted([list(t) for t in need])}
        except AdapterError as exc:
            plan["error"] = error_of(exc)
        out["plan_zoom"].append(plan)

    out["trace_angles"] = []
    traces = [
        ([[1.0, 0.5], [0.0, 0.5], [0.5, 0.0]], 90.0, 1.0),
        ([[0.0, 0.5], [0.75, 0.25], [1.0, 0.5]], 360.0, 4.0),
        ([[0.1, 0.2], [0.1, 0.3], [0.5, 0.4], [0.5, 0.4], [0.9, 0.1]], 60.0, 1.5),
        ([[0.0, 0.0], [-0.0, 1.0], [1.0, 1.0]], 120.0, 1.5),
        ([[0.2, 0.2], [0.4, 0.3], [0.6, 0.1]], 120.000001, 0.2),
    ]
    for _ in range(10 * k):
        n = rng.randint(3, 40)
        tr = [[round(rng.random(), rng.choice([2, 4, 17])), rng.random()] for _ in range(n)]
        traces.append((tr, rng.choice([5.0, 30.0, 60.0, 119.5, 120.0, 180.0, 360.0, rng.uniform(5, 360)]),
                       rng.uniform(0.2, 19)))  # fmt: skip
    for tr, fov, aspect in traces:
        az, el = sk.trace_angles(tr, fov, aspect)
        out["trace_angles"].append({"trace": tr, "fov": fov, "aspect": aspect,
                                    "az": [float(v) for v in az], "el": [float(v) for v in el]})  # fmt: skip

    out["fit_trace"] = []
    fit_cases: list[dict[str, Any]] = [
        {"count": 600, "start": 0.0, "span": 60.0, "a": 0.0, "b": 0.0, "f1": 0.05, "f2": 0.01, "p": 0.0,
         "full": False, "trace": [[0.1, 0.4], [0.5, 0.4], [0.9, 0.4]], "fov": 10.0, "aspect": 1.5,
         "heading": 30.0, "tol": 5.0, "fov_tol": 0.0},
        {"count": 2048, "start": 0.0, "span": 360.0, "a": 2.0, "b": 1.0, "f1": 0.05, "f2": 0.013, "p": 0.3,
         "full": True, "trace": [[0.1, 0.4], [0.3, 0.2], [0.6, 0.45], [0.9, 0.3]], "fov": 50.0, "aspect": 1.5,
         "heading": None, "tol": 10.0, "fov_tol": 0.2},
        {"count": 256, "start": 350.0, "span": 20.0, "a": 1.0, "b": 0.5, "f1": 0.2, "f2": 0.07, "p": 1.0,
         "full": False, "trace": [[0.0, 0.4], [0.5, 0.2], [1.0, 0.4]], "fov": 60.0, "aspect": 1.5,
         "heading": 0.0, "tol": 10.0, "fov_tol": 0.0},
        {"count": 400, "start": 10.0, "span": 40.0, "a": 1.0, "b": 0.5, "f1": 0.2, "f2": 0.07, "p": 1.0,
         "full": False, "trace": [[0.0, 0.4], [0.5, 0.2], [1.0, 0.4]], "fov": 60.0, "aspect": 1.5,
         "heading": 300.0, "tol": 1.0, "fov_tol": 0.0},
    ]  # fmt: skip
    for _ in range(25 * k):
        span = rng.choice([360.0, rng.uniform(10, 200)])
        count = max(256, min(2048, round(span / 0.05)))
        n = rng.randint(3, 30)
        fit_cases.append({
            "count": count, "start": rng.uniform(0, 360), "span": span, "a": rng.uniform(0, 5),
            "b": rng.uniform(0, 3), "f1": rng.uniform(0.001, 0.3), "f2": rng.uniform(0.001, 0.3),
            "p": rng.uniform(0, 6), "full": span >= 360.0,
            "trace": [[rng.random(), rng.random()] for _ in range(n)],
            "fov": rng.uniform(5, 360), "aspect": rng.uniform(0.2, 19),
            "heading": None if span >= 360.0 or rng.random() < 0.2 else rng.uniform(0, 360),
            "tol": rng.uniform(0, 180), "fov_tol": rng.choice([0.0, rng.uniform(0, 0.5)]),
        })  # fmt: skip
    for c in fit_cases:
        az = sk.azimuth_grid(c["start"], c["span"], c["count"])
        i = np.arange(c["count"], dtype=np.float64)
        sky = c["a"] * np.sin(i * c["f1"] + c["p"]) + c["b"] * np.cos(i * c["f2"])
        h = sk.Horizon(azimuths=az, dist=np.asarray([1.0]), cover=np.zeros((1, 1), np.float32), elevation=sky,
                       distance=sky, height=sky, ground=0.0, eye=0.0)  # fmt: skip
        case = dict(c)
        try:
            fit = sk.fit_trace(h, step=c["span"] / c["count"], full_circle=c["full"], trace=c["trace"],
                               fov=c["fov"], aspect=c["aspect"], heading=c["heading"], tolerance=c["tol"],
                               fov_tolerance=c["fov_tol"])  # fmt: skip
            case["ok"] = {"rmse": fit.rmse, "score": fit.score, "heading": fit.heading,
                          "vertical_offset": fit.vertical_offset, "fov": fit.fov}  # fmt: skip
        except AdapterError as exc:
            case["error"] = error_of(exc)
        out["fit_trace"].append(case)

    out["decode_tile"] = decode_cases(rng, k)
    out["tiles"] = []
    for spec, z, x, y in [
        ({"kind": "massif"}, 12, 2139, 1458),
        ({"kind": "ridge"}, 12, 0, 1450),
        ({"kind": "plateau", "edge_lat": 46.09, "height": 1000.0}, 13, 4278, 2918),
        ({"kind": "waves", "a": 1200.0, "f": 40.0, "g": 33.0, "base": 1500.0}, 10, 530, 360),
        ({"kind": "flat"}, 9, 10, 20),
    ]:
        heights = sk.decode_tile(tile_png(spec, z, x, y), "terrarium")
        out["tiles"].append({"spec": spec, "z": z, "x": x, "y": y, "heights": arr(heights)})
    return out


def png_of(a: np.ndarray, mode: str, **kw: Any) -> bytes:
    buf = io.BytesIO()
    Image.fromarray(a, mode).save(buf, format=kw.pop("format", "PNG"), **kw)
    return buf.getvalue()


def pattern(h: int, w: int, bands: int, seed: int) -> np.ndarray:
    """A picture that compresses well but has every value: stripes plus a little noise."""
    nprng = np.random.default_rng(seed)
    i, j = np.mgrid[0:h, 0:w]
    planes = [(i * (3 + 2 * b) + j * (5 + b) + seed) % 256 for b in range(bands)]
    a = np.stack(planes, axis=-1) if bands > 1 else planes[0]
    noise = nprng.integers(0, 2, a.shape) * (nprng.random(a.shape) < 0.02)
    return ((a + noise) % 256).astype(np.uint8)


def decode_cases(rng: random.Random, k: int) -> dict[str, Any]:
    seed = rng.randrange(1 << 20)
    rgb = pattern(256, 256, 3, seed)
    grey = pattern(256, 256, 1, seed + 1)
    blobs: list[tuple[str, bytes]] = [
        ("rgb", png_of(rgb, "RGB")),
        ("rgb512", png_of(pattern(512, 512, 3, seed + 2), "RGB")),
        ("rgba", png_of(pattern(256, 256, 4, seed + 3), "RGBA")),
        ("grey", png_of(grey, "L")),
        ("la", png_of(np.dstack([grey, grey[::-1]]), "LA")),
        ("palette", _palette(np.random.default_rng(seed))),
        ("webp_lossless", png_of(rgb, "RGB", format="WEBP", lossless=True)),
        ("jpeg", png_of(rgb, "RGB", format="JPEG")),
        ("gif", png_of(grey, "L", format="GIF")),
        ("bmp", png_of(rgb[:16, :16].copy(), "RGB", format="BMP")),
        ("tiff", png_of(rgb[:16, :16].copy(), "RGB", format="TIFF")),
        ("small", png_of(rgb[:100, :100].copy(), "RGB")),
        ("wide", png_of(np.zeros((256, 512, 3), np.uint8), "RGB")),
        ("html", b"<html>blocked</html>"),
        ("empty", b""),
        ("truncated", png_of(rgb, "RGB")[:3000]),
    ]
    for i in range(2 * k):
        blobs.append((f"pattern_{i}", png_of(pattern(256, 256, 3, seed + 10 + i), "RGB")))
    cases = []
    for name, data in blobs:
        for encoding in ("terrarium", "mapbox", "image"):
            case: dict[str, Any] = {"name": name, "encoding": encoding}
            try:
                case["ok"] = arr(sk.decode_tile(data, encoding))
            except Exception as exc:  # noqa: BLE001 — every outcome is a fixture
                case["error"] = error_of(exc)
            cases.append(case)
    return {"blobs": {name: base64.b64encode(data).decode() for name, data in blobs}, "cases": cases}


def _palette(nprng: np.random.Generator) -> bytes:
    img = Image.fromarray(pattern(256, 256, 1, 7) % 16, "P")
    img.putpalette(list(nprng.integers(0, 256, 48, dtype=np.uint8)))
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    return buf.getvalue()


# ---------- runs ----------

TRUE = {"latitude": 46.3, "longitude": 8.0, "label": "true"}
DECOYS = [
    {"latitude": 46.3, "longitude": 8.12, "label": "9 km east"},
    {"latitude": 46.3, "longitude": 7.88, "label": "9 km west"},
    {"latitude": 46.345, "longitude": 8.0, "label": "5 km north"},
    {"latitude": 46.26, "longitude": 8.03, "label": "5 km south"},
    {"latitude": 46.52, "longitude": 8.06, "label": "behind the range"},
]
MASSIF = {"kind": "massif"}
TRACE = [[0.04, 0.4381], [0.1, 0.4], [0.2, 0.31], [0.33, 0.37], [0.47, 0.2963], [0.6, 0.35], [0.73, 0.41],
         [0.85, 0.3], [0.96, 0.45]]  # fmt: skip


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cfg = dict(ADAPTER.meta.config)
    cases: list[dict[str, Any]] = [
        {"tiles": {"spec": {"kind": "plateau", "edge_lat": 46.0 + 10_000.0 / M_PER_DEG, "height": 1000.0}},
         "input": {"viewpoints": [{"latitude": 46.0, "longitude": 8.0, "heading": 0}], "fov": 100,
                   "max_distance_km": 40, "eye_height_m": 2.0}},
        {"tiles": {"spec": {"kind": "plateau", "edge_lat": 46.0 + 100_000.0 / M_PER_DEG, "height": 500.0}},
         "input": {"viewpoints": [{"latitude": 46.0, "longitude": 8.0, "heading": 0}], "fov": 10,
                   "max_distance_km": 130}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE], "max_distance_km": 40}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [{**v, "heading": 5.0} for v in [DECOYS[0], DECOYS[1], TRUE, *DECOYS[2:]]],
                   "fov": 60, "max_distance_km": 40, "trace": TRACE, "heading_tolerance": 15}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [DECOYS[0], TRUE], "fov": 50, "max_distance_km": 40, "trace": TRACE}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [{**TRUE, "heading": 12.0}], "fov": 60, "max_distance_km": 40, "trace": TRACE,
                   "fov_tolerance": 0.2}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [{"latitude": 46.3, "longitude": 8.0, "heading": 10}], "fov": 60,
                   "max_distance_km": 25}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [{**TRUE, "heading": 0}], "max_distance_km": 5}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE], "max_distance_km": 150}},
        {"tiles": {"spec": MASSIF}, "config": {**cfg, "max_tiles": 4, "min_zoom": 11},
         "input": {"viewpoints": [TRUE], "max_distance_km": 150}},
        {"tiles": {"spec": MASSIF, "missing": "last3"},
         "input": {"viewpoints": [{**TRUE, "heading": 0}], "max_distance_km": 25}},
        {"tiles": {"spec": MASSIF, "missing": "all"},
         "input": {"viewpoints": [{**TRUE, "heading": 0}], "max_distance_km": 25}},
        {"tiles": {"spec": MASSIF, "encoding": "image"}, "input": {"viewpoints": [TRUE]}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [{**TRUE, "heading": 0}], "max_distance_km": 5, "source": "dem2"}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE] * 9}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE], "max_distance_km": 300}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE], "trace": [[0.5, 0.2], [0.52, 0.3], [0.55, 0.3]]}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE], "trace": [[0.1, 0.2], [0.5, 1.3], [0.9, 0.3]]}},
        {"tiles": {"spec": MASSIF}, "input": {"viewpoints": [TRUE], "trace": [[0.1, 0.2], [0.1, 0.3], [0.9, 0.3]]}},
        {"tiles": {"spec": MASSIF}, "cancelled": True, "input": {"viewpoints": [TRUE]}},
        {"tiles": {"spec": {"kind": "ridge"}},
         "input": {"viewpoints": [{"latitude": 46.0, "longitude": 179.9, "heading": 90}], "fov": 40,
                   "max_distance_km": 30}},
        {"tiles": {"spec": {"kind": "waves", "a": 900.0, "f": 60.0, "g": 45.0, "base": -200.0}},
         "input": {"viewpoints": [{"latitude": 10.0, "longitude": -60.0, "heading": 200, "label": "sea"}],
                   "fov": 150, "max_distance_km": 20, "floor_at_sea_level": False, "eye_height_m": 50}},
        {"tiles": {"spec": {"kind": "waves", "a": 900.0, "f": 60.0, "g": 45.0, "base": -200.0}},
         "input": {"viewpoints": [{"latitude": 10.0, "longitude": -60.0, "heading": 200}], "fov": 150,
                   "max_distance_km": 20}},
        {"tiles": {"spec": MASSIF}, "config": {**cfg, "max_viewpoints": "2", "max_distance_km": 50.5, "source": "x"},
         "input": {"viewpoints": [TRUE, DECOYS[2]], "max_distance_km": 50.5, "fov": 359}},
        {"tiles": {"spec": MASSIF}, "config": {**cfg, "max_viewpoints": "two"}, "input": {"viewpoints": [TRUE]}},
        {"tiles": {"spec": MASSIF}, "config": {}, "input": {"viewpoints": [{**TRUE, "heading": 359.99}],
                                                            "max_distance_km": 8, "fov": 5}},
        {"tiles": {"spec": {"kind": "flat", "height": 0.0}},
         "input": {"viewpoints": [{"latitude": 46.0, "longitude": 8.0, "heading": 30}], "fov": 10,
                   "max_distance_km": 20, "trace": [[0.1, 0.4], [0.5, 0.4], [0.9, 0.4]], "heading_tolerance": 5}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [{**TRUE, "heading": 100}], "fov": 60, "max_distance_km": 10, "aspect": 0.11,
                   "trace": [[0.0, 0.0], [0.5, 1.0], [1.0, 0.0]], "heading_tolerance": 180, "fov_tolerance": 0.5}},
        {"tiles": {"spec": MASSIF},
         "input": {"viewpoints": [{**TRUE, "heading": 100}], "fov": 200, "max_distance_km": 10,
                   "trace": [[0.0, 0.5], [0.5, 0.3], [1.0, 0.5]], "heading_tolerance": 0}},
    ]  # fmt: skip
    specs = [MASSIF, {"kind": "ridge"}, {"kind": "waves", "a": 1500.0, "f": 80.0, "g": 70.0, "base": 1000.0}]
    for _ in range(4 * k):
        spec = rng.choice(specs)
        if spec["kind"] == "ridge":
            vp: dict[str, Any] = {"latitude": rng.uniform(45.8, 46.2), "longitude": rng.uniform(179.7, 180.0)}
        elif spec["kind"] == "massif":
            vp = {"latitude": rng.uniform(46.1, 46.5), "longitude": rng.uniform(7.7, 8.3)}
        else:
            vp = {"latitude": rng.uniform(-60, 60), "longitude": rng.uniform(-180, 180)}
        if rng.random() < 0.7:
            vp["heading"] = rng.uniform(0, 359.999)
        inp: dict[str, Any] = {"viewpoints": [vp], "fov": rng.uniform(5, 360),
                               "max_distance_km": rng.uniform(1, 60), "eye_height_m": rng.uniform(0, 300)}  # fmt: skip
        if rng.random() < 0.5:
            inp["trace"] = [[rng.random(), rng.random() * 0.6] for _ in range(rng.randint(3, 12))]
            inp["heading_tolerance"] = rng.uniform(0, 40)
            inp["fov_tolerance"] = rng.choice([0.0, rng.uniform(0, 0.5)])
            inp["aspect"] = rng.uniform(0.5, 3)
        cases.append({"tiles": {"spec": spec}, "input": inp})
    return [run_one(c) for c in cases]


def run_one(case: dict[str, Any]) -> dict[str, Any]:
    t = case["tiles"]
    if t.get("missing") == "last3":  # as the Python test: the last three tiles a whole run asks for
        whole = FakeContext(ADAPTER, tiles=synthetic(t["spec"]))
        asyncio.run(ADAPTER.run(whole, TerrainInput.model_validate(case["input"])))
        t = case["tiles"] = {**t, "missing": [[z, x, y] for _s, z, x, y in whole.tile_requests[-3:]]}
    if t.get("missing") == "all":

        def tiles(*_a: object) -> MapTile | None:
            return None
    else:
        tiles = synthetic(t["spec"], encoding=t.get("encoding", "terrarium"), missing=t.get("missing"))
    ctx = FakeContext(ADAPTER, config=case.get("config"), tiles=tiles)
    if case.get("cancelled"):
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    try:
        inp = TerrainInput.model_validate(case["input"])
        summary = asyncio.run(ADAPTER.run(ctx, inp))
        out["summary"] = {"message": summary.message, "results": summary.results, "evidence": summary.evidence,
                          "tool_version": summary.tool_version}  # fmt: skip
    except asyncio.CancelledError:
        out["error"] = {"class": "Cancelled", "message": ""}
    except Exception as exc:  # noqa: BLE001 — every outcome is a fixture
        out["error"] = error_of(exc)
    out["results"] = [{**r.model_dump(mode="json"), "sha256": "<sha>"} for r in ctx.results]
    out["progress"] = [[p, m] for p, m in ctx.progress_calls]
    out["tokens"] = ctx.tokens
    out["tile_requests"] = [list(r) for r in ctx.tile_requests]
    captures = []
    for cap in ctx.captures:
        kw = {k: v for k, v in cap.items() if k not in ("data", "sha256")}
        transform = dict(kw.pop("transform"))
        transform["tool"] = transform["tool_version"] = "<tool>"
        captures.append({**kw, "transform": transform, "view": pixels_sha(ctx.blobs[cap["sha256"]])})
    out["captures"] = captures
    return out


# ---------- the font of the view's scale ----------


def axis_labels() -> dict[str, Any]:
    """Pillow's default font at each sub-pixel start `r/64` (r = 0..64; what FreeType gets is
    `round(start · 64)`), for every label the scale can show: multiples of 5 from 0 to 355."""
    font = ImageFont.load_default()
    assert isinstance(font, ImageFont.FreeTypeFont) and font.layout_engine == ImageFont.Layout.BASIC
    labels: dict[str, Any] = {}
    for az in range(0, 360, 5):
        text = f"{az:.0f}°"
        variants: list[dict[str, Any]] = []
        index = []
        for r in range(65):
            start = r / 64 if r < 64 else 0.999
            mask, offset = font.getmask2(text, "L", start=(start, 0.0))
            w, h = mask.size
            entry = {"width": w, "height": h, "offset": list(offset), "mask": bytes(mask).hex()}
            assert len(bytes(mask)) == w * h
            if entry not in variants:
                variants.append(entry)
            index.append(variants.index(entry))
        labels[text] = {"variants": variants, "by_start": index}
    return {
        "font": (
            f"Pillow {PIL.__version__} ImageFont.load_default() (Aileron Regular, size {font.size}), "
            f"FreeType {features.version('freetype2')}, basic layout"
        ),
        "labels": labels,
    }


# ---------- main ----------


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)
    schema = TerrainInput.model_json_schema()
    inputs = {"schema": schema, "cases": [verdict(raw) for raw in input_cases(rng, k)]}
    return {
        "inputs.json": dump(inputs),
        "geometry.json": dump(geometry(rng, k)),
        "runs.json": dump({"numpy": np.__version__, "pillow": PIL.__version__, "runs": run_cases(rng, k)}),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=16)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = {args.out / name: text for name, text in build(args.fuzz, args.seed).items()}
    if args.out == OUT:
        files[LABELS] = dump(axis_labels())
    if args.check:
        stale = [p.name for p, text in files.items() if not p.exists() or p.read_text() != text]
        if stale:
            sys.stderr.write(f"stale fixtures: {', '.join(stale)}; rerun {Path(__file__).name}\n")
            return 1
        return 0
    for path, text in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
