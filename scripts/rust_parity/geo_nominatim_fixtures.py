"""Parity fixtures for the `heimdall-adapter-geo-nominatim` crate (card A14, ADR-0043), written by
the Python reference adapter `heimdall/adapters/geo_nominatim/` run on its own test kit
(`FakeContext`) behind an `httpx.MockTransport` that plays Nominatim.

The Rust tests in `adapters/heimdall-adapter-geo-nominatim/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root on Python 3.12:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/geo_nominatim_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `GEO_NOMINATIM_PARITY_DIR`
at DIR to run the Rust tests on them). Without it every value is made up and the seed is fixed, so
a rerun writes the same files. Bytes are written as base64.

Dict keys of made-up inputs are sorted: the Rust side reads inputs through `serde_json` maps, which
keep keys sorted, so errors over several keys come in that order there. Nothing made up holds a
lone surrogate (this file's JSON can't write one) or an OSM id outside 64 bits (the port keeps ids
in an `i64`; its README lists the difference).

What it writes:
- `inputs.json`: `NominatimInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `parse_search` and `parse_reverse` on made-up and broken answers (the places, the
  `ParseError`'s message, or the exception Python would raise), `request_url` on made-up inputs and
  endpoints, and the text `_error` makes of a refused request's body.
- `runs.json`: runs of the adapter under made-up Nominatim answers, inputs and configs, some of them
  several runs in a row on one answer cache: per run the requests it sent (method, URL,
  User-Agent, Accept), captures, results, and the summary or the error's class, message and
  `retry_after`.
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

import httpx
from pydantic import ValidationError

from heimdall.adapters.geo_nominatim import ADAPTER
from heimdall.adapters.geo_nominatim import adapter as nominatim_adapter
from heimdall.adapters.geo_nominatim.adapter import NominatimInput, request_url
from heimdall.adapters.geo_nominatim.parse import parse_reverse, parse_search
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError, ParseError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-geo-nominatim" / "tests" / "fixtures" / "parity"
FIXTURES = ROOT / "backend" / "heimdall" / "adapters" / "geo_nominatim" / "fixtures"
ENDPOINT = "https://nominatim.openstreetmap.org"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def finite(value: Any) -> Any:
    """NaN and the infinities as `null`: what `serde_json` makes of them on the Rust side."""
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


def clean(value: Any) -> Any:
    """Raw inputs as JSON can hold them (NaN and infinities written as strings)."""
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if isinstance(value, dict):
        return {k: clean(v) for k, v in value.items()}
    if isinstance(value, list):
        return [clean(v) for v in value]
    return value


# ---------- made-up inputs ----------

QUERIES = [
    "Wawel Castle, Kraków",
    "  Example   Central ",
    "Dworzec Centralny",
    "x",
    "a & b = c?",
    "caf\u00e9 \u2028 line",
    "\U0001f600 tower",
    "Stra\u00dfe 5/7 #3",
    "~tilde_and*star-.",
    "q" * 300,
    "tab\there\nnew",
    "\u3000wide\u3000space\u3000",
    "\x1cseparator\x1f",
]
ODD_QUERIES: list[Any] = ["", "   ", "\u3000", "q" * 301, "\u00e9" * 301, 5, 1.5, True, [], {}, None, "\x85"]
LANGS = ["en", "pl,en", "de-AT", "zh-Hant", "en-GB,fr", "fil", "EN", "pt-br,es,en"]
ODD_LANGS: list[Any] = [
    "",
    "e",
    "english",
    "en; DROP",
    "en,",
    "en-",
    "en-a",
    "en-abcdefghi",
    "\u00e9n",
    "en\n",
    "en,de,fr,it,es,pt,nl,sv,da,fi,no,pl,cs,sk",
    5,
    None,
    [],
]
CODES: list[Any] = ["pl", "PL", " de ", "fr", "Us", "gb", "pl"]
ODD_CODES: list[Any] = ["pol", "p", "", "  ", "p1", "\u00e9s", "\u0130t", "\uff50\uff4c", 5, None, [], "zz"]
NUMBERS: list[Any] = [0, 1, -1, 50.0612, 19.9373, -33.86785, 151.2, 89.9999999, -179.99, 90, -90, 180, -180]
ODD_NUMBERS: list[Any] = [
    91,
    -90.0000001,
    181,
    "50.5",
    " 12 ",
    "1_0",
    "1e1",
    "x",
    "",
    True,
    False,
    None,
    [],
    {},
    float("nan"),
    float("inf"),
    -0.0,
    1e-9,
    "nan",
]
INTS: list[Any] = [1, 3, 5, 10, 17, 18, 40, "7", 7.0, True, "1_0", " 12 "]
ODD_INTS: list[Any] = [
    0,
    2,
    19,
    41,
    -1,
    2.5,
    "x",
    "",
    None,
    [],
    1e20,
    2**63,
    "99999999999999999999",
    float("nan"),
    "7.0",
    "7.5",
    False,
]


def made_viewbox(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd:
        return rng.choice(
            [
                [],
                [1, 2, 3],
                [1, 2, 3, 4, 5],
                [10, 0, 5, 1],
                [0, 1, 1, 0],
                [0, 0, 0, 1],
                [-181, 0, 0, 1],
                [0, -91, 1, 0],
                [0, 0, 181, 1],
                ["1", "2", "3", "4"],
                [0, 0, "x", 1],
                [0, None, 1, 1],
                "0,0,1,1",
                5,
                [float("nan"), 0, 1, 1],
                [True, 0, 2, 1],
                [[0], 0, 1, 1],
            ]
        )
    w, s = rng.uniform(-180, 179), rng.uniform(-90, 89)
    return rng.choice(
        [
            [19, 49, 21, 51],
            [
                round(w, rng.choice([0, 2, 6, 9])),
                round(s, 3),
                w + rng.uniform(0.0001, 1),
                s + rng.uniform(0.0001, 1),
            ],
            [-180, -90, 180, 90],
            [-0.5, 51.3, 0.3, 51.7],
        ]
    )


def made_input(rng: random.Random, odd: float) -> Any:
    if rng.random() < odd / 8:
        return rng.choice([None, [], "x", 5])
    inp: dict[str, Any] = {}
    mode = rng.random()
    forward = mode < 0.55
    if forward or rng.random() < odd / 2:
        inp["query"] = rng.choice(ODD_QUERIES) if rng.random() < odd else rng.choice(QUERIES)
    if not forward or rng.random() < odd / 2:
        pick = (lambda: rng.choice(ODD_NUMBERS)) if rng.random() < odd else (lambda: rng.choice(NUMBERS))
        if rng.random() > odd / 3:
            inp["latitude"] = pick()
        if rng.random() > odd / 3:
            inp["longitude"] = pick() if rng.random() < 0.7 else rng.uniform(-180, 180)
        if "latitude" in inp and rng.random() < 0.6 and not isinstance(inp["latitude"], (str, list, dict)):
            inp["latitude"] = rng.uniform(-90, 90)
    if rng.random() < 0.3:
        n = rng.choice([0, 1, 2, 3, 50, 51])
        codes = [rng.choice(CODES) for _ in range(n)]
        if codes and rng.random() < odd:
            codes[rng.randrange(len(codes))] = rng.choice(ODD_CODES)
        inp["country_codes"] = codes if rng.random() > odd / 4 else rng.choice(["pl", None, 5, {}])
    if rng.random() < 0.3:
        inp["viewbox"] = made_viewbox(rng, odd) if rng.random() > odd / 5 else None
    if rng.random() < 0.3:
        inp["limit"] = rng.choice(ODD_INTS) if rng.random() < odd else rng.choice(INTS)
    if rng.random() < 0.3:
        z = rng.choice(ODD_INTS) if rng.random() < odd else rng.choice(INTS)
        inp["zoom"] = z if z not in (40, 1) else 18
    if rng.random() < 0.3:
        inp["language"] = rng.choice(ODD_LANGS) if rng.random() < odd else rng.choice(LANGS)
    if rng.random() < 0.1:
        inp[rng.choice(["note", "bounded", "format"])] = "ignored"
    return inp


def input_cases(rng: random.Random, k: int) -> list[Any]:
    fixed: list[Any] = [
        {},
        {"query": "x", "latitude": 1, "longitude": 2},
        {"latitude": 1},
        {"longitude": 1},
        {"query": "   "},
        {"query": "x", "country_codes": ["POL"]},
        {"query": "x", "viewbox": [10, 0, 5, 1]},
        {"query": "x", "language": "en; DROP"},
        {"latitude": 91, "longitude": 0},
        {
            "query": "  Example   Central ",
            "country_codes": ["PL", "de", "pl"],
            "viewbox": [19, 49, 21, 51],
            "limit": 5,
        },
        {"latitude": 50.0612, "longitude": 19.9373, "zoom": 17, "language": "pl,en"},
        {"query": None, "latitude": None, "longitude": None},
        {"query": "x", "latitude": None, "longitude": None},
        None,
    ]
    cases = fixed + [made_input(rng, rng.choice([0.0, 0.05, 0.3, 0.6])) for _ in range(400 * k)]
    return [sorted_keys(c) for c in cases]


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = NominatimInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": finite(model.model_dump(mode="json")), "errors": []}


def valid_input(rng: random.Random) -> dict[str, Any]:
    while True:
        raw = sorted_keys(made_input(rng, rng.choice([0.0, 0.0, 0.1])))
        try:
            NominatimInput.model_validate(raw)
            return raw
        except ValidationError:
            continue


# ---------- made-up answers ----------

ODD_SCALARS: list[Any] = [
    True,
    False,
    0,
    1,
    -3,
    1.5,
    -0.0,
    1e300,
    "1",
    " 2.5 ",
    "1_000",
    "1__0",
    "_1",
    "abc",
    "",
    "nan",
    "-inf",
    "Infinity",
    "1e400",
    "\u0661\u0662",
    "\u00a012\u2003",
    "0x10",
    None,
    [],
    {},
    [1, "a"],
    {"a": None},
    2**63 - 1,
    -(2**63),
]
NAMES = ["Zamek Kr\u00f3lewski na Wawelu", "", "Example Central", "\u6771\u4eac\u99c5", "a\u2028b", "x" * 250]
ADDRESS_KEYS = [
    "road",
    "city",
    "postcode",
    "country",
    "country_code",
    "ISO3166-2-lvl4",
    "house_number",
    "suburb",
]


def made_place(rng: random.Random, chaos: float) -> Any:
    lat, lon = rng.uniform(-90, 90), rng.uniform(-180, 180)
    osm_type = rng.choice(["node", "way", "relation", "node"])
    item: dict[str, Any] = {
        "place_id": rng.randint(1, 10**9),
        "licence": "Data \u00a9 OpenStreetMap contributors, ODbL 1.0. http://osm.org/copyright",
        "osm_type": osm_type,
        "osm_id": rng.randint(1, 12_000_000_000),
        "lat": f"{lat:.7f}",
        "lon": f"{lon:.7f}",
        "category": rng.choice(["building", "amenity", "place", "highway", "boundary"]),
        "type": rng.choice(["castle", "bench", "city", "residential", "administrative"]),
        "place_rank": rng.choice([4, 8, 16, 26, 30]),
        "importance": rng.choice([0.4978198991433291, 9.99999995e-06, 0.1, 0]),
        "addresstype": "building",
        "name": rng.choice(NAMES),
        "display_name": rng.choice(NAMES[:4]) + ", " + rng.choice(["Krak\u00f3w", "Polska", "Tokyo"]),
        "address": {k: rng.choice(NAMES[:4]) for k in rng.sample(ADDRESS_KEYS, rng.randint(0, 6))},
        "boundingbox": [
            f"{lat - 0.001:.7f}",
            f"{lat + 0.001:.7f}",
            f"{lon - 0.002:.7f}",
            f"{lon + 0.002:.7f}",
        ],
    }
    if rng.random() < 0.15:
        for key in rng.sample(list(item), rng.randint(1, 4)):
            del item[key]
    for _ in range(sum(rng.random() < chaos for _ in range(4))):
        key = rng.choice(
            [
                "osm_type",
                "osm_id",
                "lat",
                "lon",
                "name",
                "display_name",
                "category",
                "type",
                "place_rank",
                "importance",
                "address",
                "boundingbox",
            ]
        )
        pick = rng.random()
        if key == "boundingbox" and pick < 0.5:
            old = item.get("boundingbox")
            box = list(old) if isinstance(old, list) and old else ["1", "2", "3", "4"]
            if rng.random() < 0.5:
                box[rng.randrange(len(box))] = rng.choice(ODD_SCALARS)
            else:
                box = box[: rng.choice([0, 3, 5])] if rng.random() < 0.5 else [*box, "5"]
            item[key] = box
        elif key == "address" and pick < 0.5:
            item[key] = {"road": rng.choice(ODD_SCALARS), str(rng.choice(ODD_SCALARS)): "x"}
        elif key == "osm_type" and pick < 0.5:
            item[key] = rng.choice(["Node", "area", "", "N", "way "])
        else:
            item[key] = rng.choice(ODD_SCALARS)
    return item


def made_doc(rng: random.Random, chaos: float, reverse: bool) -> bytes:
    if reverse:
        pick = rng.random()
        if pick < 0.15:
            doc: Any = {"error": rng.choice(["Unable to geocode", "", None, {"code": 1}])}
            if rng.random() < 0.3:
                doc["display_name"] = rng.choice(NAMES)
        elif pick < 0.2:
            doc = rng.choice([[], [made_place(rng, chaos)], None, 1, "x"])
        else:
            doc = made_place(rng, chaos)
    else:
        pick = rng.random()
        if pick < 0.1:
            doc = rng.choice([{}, {"error": "x"}, None, "x", 1])
        else:
            doc = [made_place(rng, chaos) for _ in range(rng.choice([0, 1, 1, 2, 3, 5, 10]))]
            if doc and rng.random() < chaos / 2:
                doc.insert(rng.randrange(len(doc)), rng.choice([1, "x", None, [], {}]))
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
    b'{"error": "Unable to geocode"}',
    b'{"error": "Unable to geocode", "display_name": "x", "lat": "1", "lon": "2"}',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "osm_id": true, "osm_type": "node"}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "osm_id": 0, "osm_type": "way"}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "osm_id": 1.0, "osm_type": "way"}]',
    b'[{"lat": 1e400, "lon": -1e400, "display_name": "a"}]',
    b'[{"lat": NaN, "lon": Infinity, "display_name": "a"}]',
    b'[{"lat": "1", "lon": ' + b"9" * 400 + b', "display_name": "a"}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "importance": ' + b"9" * 400 + b"}]",
    b'[{"lat": "1", "lon": "2", "display_name": "a", "boundingbox": [1, 2, ' + b"9" * 400 + b", 4]}]",
    b'[{"lat": "1", "lon": "2", "display_name": "a", "address": {"a": 1, "a": 2, "b": null}}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "address": {"x": [1.0, -0.0, 1E5, true]}}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "place_rank": true, "name": 0, "category": 1.5}]',
    b'[{"lat": "1", "lon": "2", "display_name": [], "name": "n"}]',
    b'[{"lat": "1", "lon": "2", "display_name": {"a": "b\'c"}}]',
    b'[{"lat": "1", "lon": "2", "display_name": 0.1}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "lat": "3"}]',
    b'[{"lat": " 1_5 ", "lon": "\\u0661", "display_name": "a"}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "boundingbox": ["1", "2", "3"]}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "boundingbox": "1,2,3,4"}]',
    b'[{"lat": "1", "lon": "2", "display_name": "a", "osm_id": 9223372036854775807, "osm_type": "relation"}]',
    b"\xff",
    b"[1,]",
    b"[] x",
    b"\xef\xbb\xbf[]",
    "[]".encode("utf-16"),
    b"[" * 900 + b"]" * 900,
    b'[{"lat": "1", "lon": "2", "display_name": "a", "osm_id": ' + b"1" * 4400 + b"}]",
]


def broken_variants(rng: random.Random, k: int) -> list[bytes]:
    docs = list(BROKEN_DOCS)
    for _ in range(40 * k):
        doc = made_doc(rng, 0.2, rng.random() < 0.4)
        if rng.random() < 0.5 and doc:
            doc = doc[: rng.randint(0, len(doc) - 1)]
        else:
            at = rng.randint(0, max(0, len(doc) - 1))
            doc = doc[:at] + bytes([rng.choice(b'[]{},:"\\ \n0aE.-\xff\x80')]) + doc[at + 1 :]
        docs.append(doc)
    return docs


def parse_case(raw: bytes, reverse: bool) -> dict[str, Any]:
    out: dict[str, Any] = {"raw": b64(raw), "reverse": reverse}
    try:
        data = json.loads(raw)
    except (json.JSONDecodeError, UnicodeDecodeError) as e:
        out["json_error"] = str(e)
        return out
    except Exception as e:
        out["crash"] = crash(e)["message"]
        return out
    try:
        if reverse:
            place = parse_reverse(data)
            out["ok"] = None if place is None else finite(place.model_dump(mode="json"))
        else:
            out["ok"] = [finite(p.model_dump(mode="json")) for p in parse_search(data)]
    except ParseError as e:
        out["error"] = e.message
    except Exception as e:
        out["crash"] = crash(e)["message"]
    return out


ERROR_BODIES: list[bytes] = [
    b"",
    b"plain words",
    b'{"error": {"code": 400, "message": "Parameter \'lat\' must be a number."}}',
    b'{"error": {"code": 400}}',
    b'{"error": {"message": null}}',
    b'{"error": {"message": ' + b'"' + b"m" * 300 + b'"}}',
    b'{"error": "Nothing to search for."}',
    b'{"error": ""}',
    b'{"error": 0}',
    b'{"error": 1.5}',
    b'{"error": [1, "a"]}',
    b'{"error": {}}',
    b'{"other": 1}',
    b"[1, 2]",
    b'"text"',
    b"null",
    b"<html>caf\xc3\xa9 \xff\xfe bad</html>" + b" word" * 60,
    b"\xe2\x82",
    b"\xed\xa0\x80 surrogate",
    b"[" * 900 + b"]" * 900,
    b'{"error": ' + b"1" * 4400 + b"}",
    '{"error": "w\u00e9"}'.encode("utf-16"),
    b"\xef\xbb\xbf{}",
    b'{"error": {"message": "a\\u2028b", "code": 400}}',
]


def error_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    bodies = list(ERROR_BODIES)
    for _ in range(30 * k):
        body = rng.choice(ERROR_BODIES[:13])
        at = rng.randint(0, max(0, len(body) - 1))
        bodies.append(body[:at] + bytes([rng.choice(b'[]{},:"\\ \n0aE.-\xff\x80')]) + body[at + 1 :])
    out = []
    for body in bodies:
        case: dict[str, Any] = {"raw": b64(body)}
        try:
            case["text"] = nominatim_adapter._error(body)  # pyright: ignore[reportPrivateUsage]
        except Exception as e:
            case["crash"] = crash(e)["message"]
        out.append(case)
    return out


def url_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    endpoints = [
        ENDPOINT,
        ENDPOINT + "/",
        ENDPOINT + "///",
        "https://example.org/nominatim/",
        "http://10.0.0.1:8080",
    ]
    out = []
    for _ in range(150 * k):
        raw = valid_input(rng)
        endpoint = rng.choice(endpoints)
        out.append(
            {
                "input": raw,
                "endpoint": endpoint,
                "url": request_url(endpoint, NominatimInput.model_validate(raw)),
            }
        )
    return out


def parse_cases(rng: random.Random, k: int) -> dict[str, Any]:
    docs = [(d, rng.random() < 0.5) for d in broken_variants(rng, k)]
    for _ in range(120 * k):
        reverse = rng.random() < 0.4
        docs.append((made_doc(rng, rng.choice([0.0, 0.1, 0.4, 0.8]), reverse), reverse))
    return {
        "places": [parse_case(d, r) for d, r in docs],
        "urls": url_cases(rng, k),
        "errors": error_cases(rng, k),
    }


# ---------- runs ----------

CONFIGS: list[dict[str, Any] | None] = [
    None,
    None,
    None,
    {"client_name": "Example-app/2.0 (+https://example.org)"},
    {"cache_ttl_s": 0},
    {"cache_ttl_s": "60"},
    {"cache_ttl_s": -1},
    {"max_bytes": 50},
    {"max_bytes": "100000"},
    {"cache_ttl_s": 1.5e9, "max_bytes": 2000000},
]


def made_answer(rng: random.Random, reverse: bool) -> dict[str, Any]:
    def ok(name: str) -> bytes:
        return (FIXTURES / name).read_bytes()

    pick = rng.random()
    if pick < 0.25:
        status, headers, body = rng.choice(
            [
                (429, {"Retry-After": "7"}, b""),
                (429, {}, b""),
                (429, {"Retry-After": "soon"}, b""),
                (503, {}, b""),
                (504, {}, b""),
                (500, {}, b"oops"),
                (403, {}, b"<html>Access blocked</html>"),
                (418, {}, b""),
                (404, {}, b"not found"),
                (302, {"Location": "https://elsewhere.example/"}, b""),
                (204, {}, b""),
                (400, {}, ok("bad_request.json")),
                (400, {}, rng.choice(ERROR_BODIES)),
                (200, {}, rng.choice(BROKEN_DOCS)),
            ]
        )
        return {"status": status, "headers": headers, "body": b64(body)}
    if pick < 0.4:
        name = "2026-12-18_reverse_wawel.json" if reverse else "2026-12-18_search_wawel.json"
        if rng.random() < 0.3:
            name = "2026-12-18_reverse_ocean.json" if reverse else "2026-12-18_search_empty.json"
        return {"status": 200, "headers": {"Content-Type": "application/json"}, "body": b64(ok(name))}
    return {"status": 200, "headers": {}, "body": b64(made_doc(rng, rng.choice([0.0, 0.05, 0.3]), reverse))}


def step(rng: random.Random, inp: dict[str, Any] | None = None) -> dict[str, Any]:
    if inp is None:
        inp = valid_input(rng)
    return {
        "input": inp,
        "config": rng.choice(CONFIGS),
        "cancelled": rng.random() < 0.04,
        "answer": made_answer(rng, "query" not in inp or inp.get("query") is None),
    }


def scenario(rng: random.Random) -> list[dict[str, Any]]:
    """One to four runs on one cache, repeating inputs often enough to hit it."""
    steps = [step(rng)]
    for _ in range(rng.choice([0, 0, 1, 1, 2, 3])):
        steps.append(step(rng, rng.choice(steps)["input"]) if rng.random() < 0.7 else step(rng))
    return steps


def fixed_scenarios() -> list[list[dict[str, Any]]]:
    def ok(name: str) -> dict[str, Any]:
        return {
            "status": 200,
            "headers": {"Content-Type": "application/json"},
            "body": b64((FIXTURES / name).read_bytes()),
        }

    def run(inp: dict[str, Any], answer: dict[str, Any], **kw: Any) -> dict[str, Any]:
        return {"input": sorted_keys(inp), "config": None, "cancelled": False, "answer": answer, **kw}

    wawel = {"query": "Wawel Castle, Kraków", "country_codes": ["pl"]}
    point = {"latitude": 50.054, "longitude": 19.9354}
    return [
        [run(wawel, ok("2026-12-18_search_wawel.json"))],
        [run(point, ok("2026-12-18_reverse_wawel.json"))],
        [run({"latitude": 0.0, "longitude": -30.0}, ok("2026-12-18_reverse_ocean.json"))],
        [run({"query": "Nowhere at all"}, ok("2026-12-18_search_empty.json"))],
        [
            run({"query": "Example Central"}, ok("2026-12-18_search_wawel.json")),
            run({"query": " Example  Central"}, ok("2026-12-18_search_wawel.json")),
            run({"query": "Example Central", "limit": 3}, ok("2026-12-18_search_wawel.json")),
        ],
        [
            run({"query": "Example Central"}, ok("2026-12-18_search_wawel.json")),
            run({"query": "Example Central"}, ok("2026-12-18_search_empty.json"), cancelled=True),
        ],
        [
            run({"query": "Example Central"}, {"status": 503, "headers": {}, "body": ""}),
            run({"query": "Example Central"}, ok("2026-12-18_search_wawel.json")),
        ],
        [run(wawel, ok("2026-12-18_search_wawel.json"), cancelled=True)],
        *(
            [
                run(
                    {"query": "Example Central"},
                    {"status": s, "headers": {"Retry-After": "7"}, "body": b64(body)},
                )
            ]
            for s, body in [
                (429, b""),
                (403, b"<html>Access blocked</html>"),
                (503, b""),
                (400, (FIXTURES / "bad_request.json").read_bytes()),
                (404, b""),
            ]
        ),
    ]


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    seen: list[dict[str, Any]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(
            {
                "method": request.method,
                "url": str(request.url),
                "user_agent": request.headers.get("user-agent"),
                "accept": request.headers.get("accept"),
            }
        )
        spec = case["answer"]
        return httpx.Response(spec["status"], headers=spec["headers"], content=base64.b64decode(spec["body"]))

    config = None if case["config"] is None else {**ADAPTER.meta.config, **case["config"]}
    client = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    ctx = FakeContext(ADAPTER, config=config, http=client)
    if case["cancelled"]:
        ctx.cancelled.set()
    inp = NominatimInput.model_validate(case["input"])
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
        }
        for c in ctx.captures
    ]
    out["results"] = [finite(r.model_dump(mode="json")) for r in ctx.results]
    assert not ctx.emits
    assert not ctx.entities
    return out


def run_scenario(steps: list[dict[str, Any]]) -> list[dict[str, Any]]:
    nominatim_adapter._cache.clear()  # pyright: ignore[reportPrivateUsage]
    out = [asyncio.run(run_one(s)) for s in steps]
    nominatim_adapter._cache.clear()  # pyright: ignore[reportPrivateUsage]
    return out


def run_cases(rng: random.Random, k: int) -> list[list[dict[str, Any]]]:
    cases = fixed_scenarios() + [scenario(rng) for _ in range(120 * k)]
    return [run_scenario(c) for c in cases]


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(clean(raw)) for raw in input_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": NominatimInput.model_json_schema(), "cases": inputs}),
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
            sys.stderr.write(f"stale geo_nominatim fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
