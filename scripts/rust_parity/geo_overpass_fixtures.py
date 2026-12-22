"""Parity fixtures for the `heimdall-adapter-geo-overpass` crate (card A13, ADR-0043), written by the
Python reference adapter `heimdall/adapters/geo_overpass/` run on its own test kit (`FakeContext`)
behind an `httpx.MockTransport` that plays Overpass.

The Rust tests in `adapters/heimdall-adapter-geo-overpass/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root on Python 3.12:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/geo_overpass_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `GEO_OVERPASS_PARITY_DIR` at
DIR to run the Rust tests on them). Without it every value is made up and the seed is fixed, so a
rerun writes the same files. Bytes are written as base64.

Dict keys of made-up inputs are sorted: the Rust side reads inputs through `serde_json` maps, which
keep keys sorted, so errors over several keys come in that order there.

What it writes:
- `inputs.json`: `OverpassInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `parse_answer` on made-up and broken answers (the hits, remark and timestamp, the
  `ParseError`'s message, or the exception Python would raise), `build_query` on made-up features
  and areas (the text, or the `InvalidInput`'s message) and `ring_area_km2` on made-up rings.
- `runs.json`: runs of the adapter under made-up Overpass answers, inputs and configs: the requests
  it sent (method, URL, User-Agent, the form's `data`), captures, results, progress calls, and the
  summary or the error's class, message and `retry_after`.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import json
import math
import random
import sys
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs

import httpx
from pydantic import ValidationError

from heimdall.adapters.geo_overpass import ADAPTER
from heimdall.adapters.geo_overpass.adapter import OverpassInput
from heimdall.adapters.geo_overpass.parse import parse_answer
from heimdall.adapters.geo_overpass.query import bbox_ring, build_query, ring_area_km2
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError, InvalidInput, ParseError
from heimdall.geoint.types import NearFeatureValue

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-geo-overpass" / "tests" / "fixtures" / "parity"
ENDPOINT = "https://overpass-api.de/api/interpreter"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def finite(value: Any) -> Any:
    """NaN and the infinities as `null`: what `serde_json` makes of them on the Rust side, which has
    no JSON number for them (the reference's JSON dumps can't write them either)."""
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, dict):
        return {k: finite(v) for k, v in value.items()}
    if isinstance(value, list):
        return [finite(v) for v in value]
    return value


def b64(raw: bytes) -> str:
    return base64.b64encode(raw).decode()


def sorted_keys(value: Any) -> Any:
    if isinstance(value, dict):
        return {k: sorted_keys(value[k]) for k in sorted(value)}
    if isinstance(value, list):
        return [sorted_keys(v) for v in value]
    return value


def crash(exc: BaseException) -> dict[str, Any]:
    """An exception the reference doesn't catch: the job runner reports it as an internal error."""
    return {"class": "InternalError", "message": f"{type(exc).__name__}: {exc}", "retry_after": None}


# ---------- made-up inputs ----------

TAG_KEYS = ["amenity", "religion", "name", "waterway", "railway", "natural", "highway", "building"]
TAG_VALUES = ["place_of_worship", "christian", "river", "rail", "peak", "residential", "yes", None]
ODD_TEXT = [
    "",
    "a\nb",
    "tab\there",
    'St. "Mary\\s"',
    "x" * 255,
    "x" * 256,
    "\u00e9glise",
    "\U0001f600" * 3,
    "a" * 300,
    "\x7f",
    "\x1f",
    " ",
    "ünïcödé " * 40,
]
ODD_VALUES: list[Any] = [5, 1.5, True, [], {}, None, "ok", -1, "200", "1e3", 0, 50000, 50001, 1e-9, "x"]


def made_tags(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 3:
        return rng.choice([None, [], "amenity", 5, {}])
    tags: dict[str, Any] = {}
    for _ in range(rng.choice([1, 1, 2, 2, 3, 0, 11])):
        tags[rng.choice(TAG_KEYS) + rng.choice(["", "", "", ":en"])] = rng.choice(TAG_VALUES)
    if rng.random() < odd:
        tags[rng.choice(ODD_TEXT) or "k"] = rng.choice(TAG_VALUES)
    if rng.random() < odd:
        tags[rng.choice(TAG_KEYS)] = rng.choice([*ODD_TEXT, 5, 1.5, True, [], {}])
    if rng.random() < 0.15:
        for i in range(rng.choice([9, 10, 11])):
            tags[f"k{i}"] = None
    return tags


def made_distance(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd:
        return rng.choice([*ODD_VALUES, float("nan"), float("inf"), -0.0])
    return rng.choice([200, 150, 300.5, 1, 49999.99, 50000, 0.25, 12.0, 1e-7, 3e4])


def made_filter(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 4:
        return rng.choice([None, [], "x", 1])
    f: dict[str, Any] = {}
    if rng.random() > odd / 4:
        f["tags"] = made_tags(rng, odd)
    if rng.random() < 0.6:
        f["distance_m"] = made_distance(rng, odd)
    if rng.random() < odd / 3:
        f[rng.choice(["extra", "co_occurs", "radius"])] = 1
    return f


def made_value(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 4:
        return rng.choice([None, [], "x", 1])
    v = made_filter(rng, odd)
    if not isinstance(v, dict):
        return v
    if rng.random() < 0.6:
        if rng.random() < odd / 4:
            v["co_occurs"] = rng.choice([None, {}, "x", 1])
        else:
            v["co_occurs"] = [made_filter(rng, odd) for _ in range(rng.choice([0, 1, 2, 3, 5, 6]))]
    return v


def made_constraint(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 4:
        return rng.choice([None, [], "near_feature", 1])
    c: dict[str, Any] = {}
    if rng.random() > odd / 5:
        c["kind"] = "near_feature" if rng.random() > odd / 2 else rng.choice(["driving_side", "", 5, None])
    if rng.random() > odd / 5:
        c["value"] = made_value(rng, odd)
    if rng.random() < odd / 4:
        c["extra"] = True
    return c


BOXES: list[list[Any]] = [
    [19.80, 49.95, 20.10, 50.12],
    [0, 0, 1, 1],
    [10, 60, 11, 61],
    [-0.5, 51.3, 0.3, 51.7],
    [179.5, -1, 180, 0],
    [-180, -90, -179.9, -89.9],
    [19, 49, 21, 51],
    [-73.99, 40.70, -73.94, 40.80],
    [139.6, 35.6, 139.8, 35.75],
    [7.7, 45.95, 7.8, 46.05],
]


def made_bbox(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 3:
        return rng.choice(
            [
                [],
                [1, 2, 3],
                [1, 2, 3, 4, 5],
                [179, 0, -179, 1],
                [0, 1, 1, 0],
                [0, 0, 0, 1],
                [-181, 0, 0, 1],
                [0, -91, 1, 0],
                [0, 0, 181, 1],
                ["1", "2", "3", "4"],
                [0, 0, "x", 1],
                [0, None, 1, 1],
                "0,0,1,1",
                {"west": 0},
                5,
                [float("nan"), 0, 1, 1],
                [0, 0, float("inf"), 1],
                [True, 0, 2, 1],
                [[0], 0, 1, 1],
            ]
        )
    box = list(rng.choice(BOXES))
    if rng.random() < 0.5:
        w, s = rng.uniform(-179, 178), rng.uniform(-89, 88)
        box = [
            round(w, rng.choice([2, 4, 7])),
            round(s, 3),
            w + rng.uniform(0.001, 0.6),
            s + rng.uniform(0.001, 0.5),
        ]
    return box


def made_ring(rng: random.Random, odd: float) -> Any:
    lon, lat = rng.uniform(-179, 178), rng.uniform(-80, 79)
    n = rng.choice([3, 4, 5, 6, 10, 30])
    pts = []
    for i in range(n):
        a = 2 * math.pi * i / n
        r = rng.uniform(0.01, 0.4)
        p: list[Any] = [lon + r * math.cos(a), lat + r * math.sin(a)]
        if rng.random() < 0.1:
            p.append(rng.uniform(0, 3000))
        pts.append(p)
    pts.append(list(pts[0]))
    if rng.random() < odd:
        pick = rng.random()
        if pick < 0.2:
            pts = pts[:-1]
        elif pick < 0.3:
            pts = pts[:3]
        elif pick < 0.45:
            pts[1] = [200, 0]
        elif pick < 0.55:
            pts[2] = [0]
        elif pick < 0.65:
            pts[2] = [0, 0, 0, 0]
        elif pick < 0.75:
            pts[1] = ["1", "2"]
        elif pick < 0.8:
            pts[1] = None
        elif pick < 0.9:
            pts = [[lon + i * 1e-4, lat] for i in range(510)] + [[lon, lat]]
        else:
            pts[1] = [0, 95]
    return pts


def made_polygon(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 4:
        return rng.choice([[], "Polygon", 5, {"type": "Point", "coordinates": [0, 0]}])
    poly: dict[str, Any] = {}
    if rng.random() > odd / 5:
        poly["type"] = "Polygon" if rng.random() > odd / 3 else rng.choice(["MultiPolygon", "polygon", 1])
    if rng.random() > odd / 5:
        if rng.random() < odd / 4:
            poly["coordinates"] = rng.choice([[], None, "x", [[]], [1, 2]])
        else:
            poly["coordinates"] = [made_ring(rng, odd) for _ in range(rng.choice([1, 1, 1, 2]))]
    if rng.random() < odd / 5:
        poly["bbox"] = [0, 0, 1, 1]
    return poly


def made_input(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 8:
        return rng.choice([None, [], "x", 5])
    inp: dict[str, Any] = {}
    if rng.random() > odd / 6:
        inp["constraint"] = made_constraint(rng, odd)
    pick = rng.random()
    if pick < 0.55:
        inp["bbox"] = made_bbox(rng, odd)
    elif pick < 0.9:
        inp["polygon"] = made_polygon(rng, odd)
    elif pick < 0.95:
        inp["bbox"] = made_bbox(rng, odd)
        inp["polygon"] = made_polygon(rng, odd)
    if rng.random() < odd / 3:
        inp[rng.choice(["bbox", "polygon"])] = None
    if rng.random() < 0.1:
        inp["note"] = "ignored"
    return inp


def input_cases(rng: random.Random, k: int) -> list[Any]:
    church = {
        "kind": "near_feature",
        "value": {
            "tags": {"religion": "christian", "amenity": "place_of_worship"},
            "distance_m": 300,
            "co_occurs": [
                {"tags": {"waterway": "river"}, "distance_m": 200},
                {"tags": {"railway": "rail"}, "distance_m": 150},
            ],
        },
    }
    fixed: list[Any] = [
        {"constraint": church, "bbox": BOXES[0]},
        {"constraint": church},
        {
            "constraint": church,
            "bbox": BOXES[0],
            "polygon": {"type": "Polygon", "coordinates": [bbox_ring(BOXES[0])]},
        },
        {"constraint": church, "bbox": [179, 0, -179, 1]},
        {"constraint": {"kind": "driving_side", "value": "left"}, "bbox": BOXES[0]},
        {"constraint": church, "bbox": None, "polygon": None},
        {"bbox": BOXES[0]},
        {},
        None,
    ]
    cases = fixed + [made_input(rng, rng.choice([0.0, 0.05, 0.3, 0.6])) for _ in range(400 * k)]
    return [sorted_keys(c) for c in cases]


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = OverpassInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": finite(model.model_dump(mode="json")), "errors": []}


def clean(value: Any) -> Any:
    """Raw inputs as JSON can hold them (NaN and infinities written as strings, as they cannot be
    sent as JSON numbers either): the verdict is taken on the cleaned value."""
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if isinstance(value, dict):
        return {k: clean(v) for k, v in value.items()}
    if isinstance(value, list):
        return [clean(v) for v in value]
    return value


# ---------- parse ----------

ELEMENT_TAGS: list[Any] = [
    {"amenity": "place_of_worship", "name": "Example Church"},
    {"amenity": "place_of_worship", "religion": "christian", "building": "church"},
    {},
    None,
    {"name": 5, "ele": 1.5, "x": True, "y": None, "z": [1, "a"], "w": {"a": 1}},
    {"name:pl": "Ko\u015bci\u00f3\u0142", "note": "a\u2028b"},
    [],
    "amenity=place_of_worship",
]


def made_element(rng: random.Random, chaos: float) -> Any:
    kind = rng.choice(["node", "node", "way", "way", "relation"])
    el: dict[str, Any] = {"type": kind, "id": rng.randint(1, 12_000_000_000)}
    lat, lon = round(rng.uniform(-90, 90), 7), round(rng.uniform(-180, 180), 7)
    if kind == "node":
        el["lat"], el["lon"] = lat, lon
    elif rng.random() < 0.85:
        el["center"] = {"lat": lat, "lon": lon}
    if rng.random() < 0.85:
        el["tags"] = rng.choice(ELEMENT_TAGS[:2]) if rng.random() < 0.7 else rng.choice(ELEMENT_TAGS)
    if rng.random() < chaos:
        pick = rng.choice(["type", "id", "lat", "lon", "center", "tags", "drop"])
        odd = rng.choice(
            [
                True,
                False,
                1,
                1.0,
                -3,
                0,
                "1",
                None,
                [],
                {},
                "node",
                2**63,
                2**64 + 1,
                10**30,
                1e300,
                1e400,
                -1e400,
            ]
        )
        if pick == "id" and isinstance(odd, int) and odd > 2**63 - 1:
            odd = 2**63 - 1  # the port keeps IDs in 64 bits (its README lists the difference)
        if pick == "drop":
            el.pop(rng.choice(list(el)), None)
        elif pick in ("lat", "lon") and kind != "node" and isinstance(el.get("center"), dict):
            el["center"][pick] = odd
        else:
            el[pick] = odd
    return el


def made_doc(rng: random.Random, chaos: float) -> bytes:
    doc: dict[str, Any] = {"version": 0.6, "generator": "Overpass API 0.7.62.7 375dc00a"}
    if rng.random() < 0.85:
        doc["osm3s"] = {
            "timestamp_osm_base": rng.choice(["2026-12-18T09:41:12Z", "2026-12-19T00:00:00Z", "", None, 5]),
            "copyright": "The data included in this document is from www.openstreetmap.org.",
        }
    elif rng.random() < 0.5:
        doc["osm3s"] = rng.choice(["x", [], None, 1])
    doc["elements"] = [made_element(rng, chaos) for _ in range(rng.choice([0, 1, 2, 3, 5, 8, 12]))]
    if rng.random() < chaos:
        doc["elements"].insert(0, rng.choice([1, "x", None, [], {"type": "node"}]))
    if rng.random() < 0.25:
        doc["remark"] = rng.choice(
            [
                'runtime error: Query timed out in "query" at line 3 after 91 seconds.',
                "runtime error: Query run out of memory using about 2048 MB of RAM.",
                "runtime remark: Timeout is 90 and maxsize is 268435456.",
                "RUNTIME ERROR: something",
                "",
                0,
                ["error"],
                "E" + "rror " * 60,
                "\u0130rror",
            ]
        )
    return json.dumps(doc, ensure_ascii=rng.random() < 0.5).encode()


BROKEN_DOCS: list[bytes] = [
    b"",
    b" ",
    b"<html><body>Sorry</body></html>",
    b"[",
    b"null",
    b"1",
    b"[]",
    b'"x"',
    b"{}",
    b'{"elements": {}}',
    b'{"elements": null}',
    b'{"elements": []}',
    b'{"elements": [], "remark": "error"}',
    b'{"elements": [], "osm3s": {"timestamp_osm_base": 0}}',
    b'{"elements": [{"type": "node", "id": 1, "lat": 1, "lon": 2}], "elements": []}',
    b'{"elements": [{"type": "node", "id": true, "lat": 1, "lon": 2}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": true, "lon": false}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": NaN, "lon": Infinity}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": 1e400, "lon": -1e400}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": 1, "lon": ' + b"9" * 400 + b"}]}",
    b'{"elements": [{"type": "node", "id": 1, "lat": 1, "lon": 123456789012345678901234567890}]}',
    b'{"elements": [{"type": "node", "id": 1.0, "lat": 1, "lon": 2}]}',
    b'{"elements": [{"type": "way", "id": 1, "lat": 1, "lon": 2}]}',
    b'{"elements": [{"type": "way", "id": 1, "center": [1, 2]}]}',
    b'{"elements": [{"type": "area", "id": 1, "lat": 1, "lon": 2}]}',
    b'{"elements": [{"type": "Node", "id": 1, "lat": 1, "lon": 2}]}',
    b'{"elements": [{"type": "node", "id": 9223372036854775807, "lat": 1, "lon": 2}]}',
    b'{"elements": [{"type": "node", "id": -5, "lat": -0.0, "lon": 2}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": 1, "lon": 2, "tags": {"a": "\\u00e9", "b": "x\\ty"}}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": 1, "lon": 2, "tags": '
    b'{"a": 1e400, "b": -0.0, "c": 1E5}}]}',
    b'{"elements": [{"type": "node", "id": 1, "lat": 1, "lon": 2, "tags": '
    b'{"a": [NaN, null], "b": {"c": "d\'e"}}}]}',
    b'{"elements": [], "remark": "Error"}',
    b'{"elements": [], "remark": {"error": 1}}',
    b'{"elements": [], "remark": 1.5}',
    b"\xff",
    b'{"elements": [1,]}',
    b'{"elements": []} x',
    b"\xef\xbb\xbf{}",
    '{"elements": []}'.encode("utf-16"),
    b"[" * 900 + b"]" * 900,
    b'{"elements": [{"type": "node", "id": ' + b"1" * 4400 + b', "lat": 1, "lon": 2}]}',
]


def broken_variants(rng: random.Random, k: int) -> list[bytes]:
    docs = list(BROKEN_DOCS)
    for _ in range(40 * k):
        doc = made_doc(rng, 0.2)
        if rng.random() < 0.5 and doc:
            doc = doc[: rng.randint(0, len(doc) - 1)]
        else:
            at = rng.randint(0, max(0, len(doc) - 1))
            doc = doc[:at] + bytes([rng.choice(b'[]{},:"\\ \n0aE.-\xff\x80')]) + doc[at + 1 :]
        docs.append(doc)
    return docs


def parse_case(raw: bytes, radius: float) -> dict[str, Any]:
    out: dict[str, Any] = {"raw": b64(raw), "radius_m": radius}
    try:
        answer = parse_answer(json.loads(raw), radius_m=radius)
    except ParseError as e:
        out["error"] = e.message
        return out
    except (json.JSONDecodeError, UnicodeDecodeError) as e:
        out["json_error"] = str(e)
        return out
    except Exception as e:
        out["crash"] = crash(e)["message"]
        return out
    out["ok"] = finite(answer.model_dump(mode="json"))
    return out


def query_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    tries = 0
    while len(cases) < 150 * k and tries < 3000 * k:
        tries += 1
        value = made_value(rng, rng.choice([0.0, 0.0, 0.3]))
        try:
            feature = NearFeatureValue.model_validate(value)
        except ValidationError:
            continue
        case: dict[str, Any] = {
            "feature": feature.model_dump(mode="json"),
            "max_results": rng.choice([500, 1, 0, 10, 99999]),
            "timeout_s": rng.choice([90, 1, 30, 600]),
            "maxsize_bytes": rng.choice([268435456, 1, 1000, 2**40]),
        }
        if rng.random() < 0.5:
            case["bbox"] = made_bbox(rng, 0.0)
            kw: dict[str, Any] = {"bbox": case["bbox"]}
        else:
            ring = made_ring(rng, 0.0)
            if rng.random() < 0.1:
                ring = [[i * 1e-4, 0.0] for i in range(rng.choice([499, 500, 501]))]
            case["ring"] = ring
            kw = {"ring": ring}
        try:
            case["ql"] = build_query(
                feature,
                max_results=case["max_results"],
                timeout_s=case["timeout_s"],
                maxsize_bytes=case["maxsize_bytes"],
                **kw,
            )
        except InvalidInput as e:
            case["error"] = e.message
        cases.append(case)
    return cases


def area_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    rings = [bbox_ring(b) for b in BOXES] + [list(reversed(bbox_ring(BOXES[1])))]
    rings += [made_ring(rng, 0.0) for _ in range(100 * k)]
    rings += [bbox_ring(made_bbox(rng, 0.0)) for _ in range(100 * k)]
    return [{"ring": r, "km2": ring_area_km2(r)} for r in rings]


def parse_cases(rng: random.Random, k: int) -> dict[str, Any]:
    docs = broken_variants(rng, k) + [made_doc(rng, rng.choice([0.0, 0.1, 0.4])) for _ in range(80 * k)]
    return {
        "answers": [parse_case(d, rng.choice([300.0, 1.0, 200.0, 0.5])) for d in docs],
        "queries": query_cases(rng, k),
        "areas": area_cases(rng, k),
    }


# ---------- runs ----------

CHURCH = {
    "kind": "near_feature",
    "value": {
        "tags": {"amenity": "place_of_worship", "religion": "christian"},
        "distance_m": 300,
        "co_occurs": [
            {"tags": {"waterway": "river"}, "distance_m": 200},
            {"tags": {"railway": "rail"}, "distance_m": 150},
        ],
    },
}

CONFIGS: list[dict[str, Any] | None] = [
    None,
    None,
    None,
    {"max_results": 1},
    {"max_results": 0},
    {"max_results": "2", "query_timeout_s": "30"},
    {"max_area_km2": 100},
    {"max_area_km2": "1e9", "maxsize_bytes": 1000},
    {"max_bytes": 50},
    {"max_area_km2": 12345.5},
]


def made_answer(rng: random.Random) -> dict[str, Any]:
    pick = rng.random()
    if pick < 0.2:
        status, headers, body = rng.choice(
            [
                (429, {"Retry-After": "7"}, b""),
                (429, {}, b""),
                (429, {"Retry-After": "soon"}, b""),
                (504, {}, b""),
                (502, {}, b"Bad gateway"),
                (500, {}, b""),
                (403, {}, b""),
                (418, {}, b""),
                (404, {}, b"not found"),
                (302, {"Location": "https://elsewhere.example/"}, b""),
                (204, {}, b""),
                (
                    400,
                    {},
                    b'<?xml version="1.0"?>\n<html><body><p><strong style="color:#FF0000">Error</strong>: '
                    b"line 2: parse error: Key expected - '\"' found. </p>\n</body></html>",
                ),
                (400, {}, b"<p>caf\xc3\xa9 \xff\xfe bad</p>" + b" word" * 80),
                (400, {}, b""),
                (200, {}, rng.choice(BROKEN_DOCS)),
            ]
        )
        return {"status": status, "headers": headers, "body": b64(body)}
    return {"status": 200, "headers": {}, "body": b64(made_doc(rng, 0.1))}


def scenario(rng: random.Random) -> dict[str, Any]:
    inp: dict[str, Any] = {"constraint": CHURCH if rng.random() < 0.3 else None}
    while True:
        if inp["constraint"] is None:
            inp["constraint"] = made_constraint(rng, 0.0)
        if rng.random() < 0.6:
            inp["bbox"] = made_bbox(rng, 0.0)
            inp.pop("polygon", None)
        else:
            inp["polygon"] = made_polygon(rng, 0.0)
            inp.pop("bbox", None)
        inp = sorted_keys(inp)
        try:
            OverpassInput.model_validate(inp)
            break
        except ValidationError:
            inp = {"constraint": None}
    return {
        "input": inp,
        "config": rng.choice(CONFIGS),
        "cancelled": rng.random() < 0.04,
        "answer": made_answer(rng),
    }


def fixed_scenarios() -> list[dict[str, Any]]:
    fixtures = ROOT / "backend" / "heimdall" / "adapters" / "geo_overpass" / "fixtures"

    def ok(name: str) -> dict[str, Any]:
        return {"status": 200, "headers": {}, "body": b64((fixtures / name).read_bytes())}

    ring = [[19.9, 50.0], [20.0, 50.0], [20.0, 50.1], [19.9, 50.0]]
    box = {"constraint": CHURCH, "bbox": BOXES[0]}
    base = {"input": box, "config": None, "cancelled": False}
    return [
        {**base, "answer": ok("three_features.json")},
        {**base, "answer": ok("empty.json")},
        {**base, "answer": ok("timed_out.json")},
        {**base, "answer": ok("three_features.json"), "config": {"max_results": 1}},
        {**base, "answer": ok("three_features.json"), "cancelled": True},
        {**base, "input": {"constraint": CHURCH, "bbox": [19, 49, 21, 51]}, "answer": ok("empty.json")},
        {
            **base,
            "input": {"constraint": CHURCH, "polygon": {"type": "Polygon", "coordinates": [ring]}},
            "answer": ok("empty.json"),
        },
        {
            **base,
            "input": {
                "constraint": {"kind": "near_feature", "value": {"tags": {"name": ""}}},
                "bbox": BOXES[0],
            },
            "answer": ok("empty.json"),
        },
        *(
            {
                **base,
                "answer": {
                    "status": s,
                    "headers": {"Retry-After": "7"},
                    "body": b64(b"<p>Error: line 2: parse error</p>"),
                },
            }
            for s in (429, 504, 502, 400)
        ),
    ]


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    seen: list[dict[str, Any]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        form = parse_qs(request.content.decode(), keep_blank_values=True)
        agent = request.headers.get("user-agent")
        seen.append({"method": request.method, "url": str(request.url), "user_agent": agent, "form": form})
        spec = case["answer"]
        return httpx.Response(spec["status"], headers=spec["headers"], content=base64.b64decode(spec["body"]))

    config = None if case["config"] is None else {**ADAPTER.meta.config, **case["config"]}
    client = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    ctx = FakeContext(ADAPTER, config=config, http=client)
    if case["cancelled"]:
        ctx.cancelled.set()
    inp = OverpassInput.model_validate(case["input"])
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        retry = getattr(e, "retry_after", None)
        out["error"] = {"class": type(e).__name__, "message": str(e), "retry_after": retry}
    except asyncio.CancelledError:
        out["summary"] = None
        out["error"] = {"class": "Cancelled", "message": "", "retry_after": None}
    except Exception as e:
        out["summary"] = None
        out["error"] = crash(e)
    out["requests"] = seen
    out["captures"] = [
        {
            "sha256": c["sha256"],
            "mime": c.get("mime"),
            "source_url": c.get("source_url"),
            "original_name": c.get("original_name"),
            "transform": c.get("transform"),
        }
        for c in ctx.captures
    ]
    out["results"] = [finite(r.model_dump(mode="json")) for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    assert not ctx.emits
    assert not ctx.entities
    return out


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases = fixed_scenarios() + [scenario(rng) for _ in range(150 * k)]
    return [asyncio.run(run_one(c)) for c in cases]


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(clean(raw)) for raw in input_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": OverpassInput.model_json_schema(), "cases": inputs}),
        "parse.json": dump(parse_cases(rng, k)),
        "runs.json": dump(run_cases(rng, k)),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    if sys.version_info[:2] != (3, 12):
        sys.stderr.write("run this on Python 3.12, the backend image's\n")
        return 1
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale geo_overpass fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
