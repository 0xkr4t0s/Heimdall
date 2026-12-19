"""Parity fixtures for the `heimdall-adapter-geo-streetview` crate (card A26, ADR-0043), written by
the Python reference adapter `heimdall/adapters/geo_streetview/` run on its own test kit
(`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-geo-streetview/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/geo_streetview_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `GEO_STREETVIEW_PARITY_DIR`
at DIR to run the Rust tests on them). The seed is fixed, so a rerun writes the same files.

What it writes:
- `unicode.json`: Python's `\\d` (the first code point of each run of ten digits) and `\\w`
  (inclusive ranges), which the crate's `pyunicode.rs` must hold.
- `parse.json`: `parse.py` on many values: addresses read, addresses built, capture dates, zoom,
  distances, bearings, destinations, turns, sweeps and `round(x, 1)`. Floats as `repr`.
- `inputs.json`: `StreetViewInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `runs.json`: runs of the adapter on `FakeContext` with a stand-in viewer page on a virtual clock
  (`time.monotonic` and `asyncio.sleep` patched, `pause` off): a road of panoramas the stand-in
  snaps requests to, and what it shows (a consent page, a challenge, late dates, pictures that
  keep sharpening). Each run records every page call in order, the results, captures, progress,
  hand-offs, log lines, rate-limit tokens, the virtual time spent, and the summary or the error.
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import random
import sys
import unicodedata
from fractions import Fraction
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.geo_streetview import ADAPTER, adapter
from heimdall.adapters.geo_streetview.adapter import SEL, StreetViewInput
from heimdall.adapters.geo_streetview.parse import (
    bearing_deg,
    capture_date,
    destination,
    distance_m,
    fov_for_zoom,
    google_state,
    sweep_headings,
    turn_deg,
    view_url,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import ERROR_CLASSES, AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-geo-streetview" / "tests" / "fixtures"
GOOGLE = SEL.at("sources.google")


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def r(x: float | None) -> str | None:
    return None if x is None else repr(float(x))


# ---------- unicode ----------


def unicode_tables() -> dict[str, Any]:
    zeros = [c for c in range(0x110000) if chr(c).isdecimal() and unicodedata.decimal(chr(c)) == 0]
    ranges: list[list[int]] = []
    start = None
    for c in range(0x110001):
        word = c < 0x110000 and (chr(c).isalnum() or c == 0x5F)
        if word and start is None:
            start = c
        if not word and start is not None:
            ranges.append([start, c - 1])
            start = None
    return {"unidata_version": unicodedata.unidata_version, "decimal_zeros": zeros, "word_ranges": ranges}


# ---------- parse.py ----------

DIGITS = ["0", "7", "\u0663", "\u06f5", "\u0967", "\uff17", "\U0001d7d0", "\u00b2", "\u2167"]
SPACES = [" ", "\t", "\n", "\x1c", "\x1f", "\u00a0", "\u2003", "\u3000", "\u200b", "\u180e", ""]


def rand_number(rng: random.Random) -> str:
    sign = rng.choice(["", "", "-", "+"])
    whole = "".join(rng.choice(["1", "4", "8", "0", "9", "2"]) for _ in range(rng.randint(0, 3)))
    if rng.random() < 0.15:
        whole += rng.choice(DIGITS)
    frac = ""
    if rng.random() < 0.7:
        frac = "." + "".join(rng.choice("0123456789") for _ in range(rng.randint(0, 8)))
    if rng.random() < 0.05:
        whole = "9" * rng.randint(300, 320)
    return sign + whole + frac


FIELD_TOKENS = ["a", "y", "h", "t", "z", "m", "x", "A", "", "e5", "3a\n", "90y\n"]
DATA_PARTS = [
    "!3m7!1e1!3m5",
    "!1s9lllHbMj-DP8Np1lJIEKiA",
    "!1sCIHM0ogKEICAgIC419qrhgE",
    "!1sab%2Bcd%20ef",
    "!1s%E2%82%AC%zz%",
    "!1s%F0%80%80x",
    "!1s%C3",
    "!1s\u00e9t\u00e9%C3%A9",
    "!1s",
    "!2e0",
    "!2e10",
    "!2e\u0661",
    "!2e",
    "!6shttps:%2F%2Fx",
    "!7i13312!8i6656",
    "/",
    "?",
    "#",
]


def rand_url(rng: random.Random) -> str:
    host = rng.choice(["https://www.google.com", "https://www.google.fr", "", "x"])
    prefix = rng.choice(["/maps/", "/maps/place/X/", "/maps/a/b/", "/map/", "/maps/@/", "/maps/x?y/"])
    lat, lon = rand_number(rng), rand_number(rng)
    tokens = []
    for _ in range(rng.randint(0, 6)):
        tokens.append(rand_number(rng) + rng.choice(FIELD_TOKENS))
    fields = ",".join(tokens)
    url = f"{host}{prefix}@{lat},{lon},{fields}"
    if rng.random() < 0.8:
        url += rng.choice(["/data=", "/data=", "/dat=", "/data=/data="])
        url += "".join(rng.choice(DATA_PARTS) for _ in range(rng.randint(0, 5)))
    if rng.random() < 0.5:
        url += rng.choice(["?hl=en&entry=ttu", "#frag", "/x", ""])
    return url


FIXED_URLS = [
    "https://www.google.com/maps/@48.8583946,2.3400275,33a,53.1y,200h,100t/data=!3m7!1e1!3m5"
    "!1s9lllHbMj-DP8Np1lJIEKiA!2e0!6shttps:%2F%2Fstreetviewpixels-pa.clients6.google.com?hl=en&entry=ttu",
    "https://www.google.com/maps/@48.85755,2.29535,0a,90y,315h,90t/data=!3m7!1e1!3m5"
    "!1sCIHM0ogKEICAgIC419qrhgE!2e10!6shttps:%2F%2Flh3.googleusercontent.com%2Fgpms-cs-s%2Fx",
    "https://www.google.com/maps/@47.5,-35,0a,90y,90h,90t/data=!3m3!1e1!3m1!6shttps:%2F%2Fx?hl=en",
    "https://www.google.com/maps/place/X/@-33.1,151.2,3a,90y/data=!3m4!1e1!3m2!1sabcdefgh_-12!2e0",
    "https://www.google.com/maps/@48.85,2.29,17z?entry=ttu",
    "https://www.google.com/maps/@48.85,2.29,1500m/data=!3m1!1e3",
    "https://www.google.com/maps/@?api=1&map_action=pano&viewpoint=48.85,2.29",
    "https://consent.google.com/m?continue=x",
    "about:blank",
    "",
    "/maps/@1,2,",
    "/maps/@1,2,3a,4a,5h,6h/data=!1sabc",
    "/maps/@\u0664\u0668.\u0665,2,3a\n/data=!1sX",
    "/maps/@1.5,2.5,3a,-400h,-30t,0y/data=!1sX!2e0!2e3",
    "/maps/@1,2,3a/data=!2e5!1sY",
]


def state_of(url: str) -> dict[str, Any]:
    s = google_state(url)
    return {
        "url": url,
        "kind": s.kind,
        "lat": r(s.lat),
        "lon": r(s.lon),
        "heading": r(s.heading),
        "pitch": r(s.pitch),
        "fov": r(s.fov),
        "pano_id": s.pano_id,
        "contributed": s.contributed,
    }


DATE_FRAGMENTS = [
    "Image capture: ",
    "IMAGE CAPTURE ",
    "image capture-",
    "Image capture \u2013 ",
    "\u0130mage capture: ",
    "\u0131mage capture: ",
    "street view ",
    "Street V\u0130ew ",
    "Google Street View\n",
    "Captured on ",
    "captured ",
    "capturedon ",
    "Captured on  ",
    "May",
    "may",
    "MAY",
    "Sept.",
    "Sep",
    "September",
    "Septembers",
    "\u017fep",
    "Jul",
    "Kel",
    "\u212aov",
    "Nov",
    "Dec.",
    "Foo",
    "Mayday",
    "Ma",
    "Ma\u0301y",
    "\u00e9May",
    "_May",
    "1May",
    "2019",
    "2014",
    "1899",
    "20199",
    "2019_",
    "2019a",
    "\u0662\u0660\u0661\u0669",
    "20\u0661\u0669",
    "2\u00b2019",
    "\u00a9 2026 Google",
    "Paris",
    "\n",
    ".",
    ":",
    "-",
    "\u2013",
    "on",
    "On ",
    "x",
]


def rand_text(rng: random.Random) -> str:
    parts = []
    for _ in range(rng.randint(0, 8)):
        parts.append(rng.choice(DATE_FRAGMENTS))
        if rng.random() < 0.6:
            parts.append(rng.choice(SPACES))
    return "".join(parts)


FIXED_TEXTS = [
    "Image capture: Jul 2014 \u00a9 2026 Google Global Terms",
    "Seine\nGoogle Street View\nJul 2014",
    "Street View - Sept. 2022",
    "Paris\nNov 2023\nSee more dates",
    "\u00a9 2026 Google",
    "",
    "May 2019",
    "Captured on Foo 2019 and May 2018",
    "Image capture: Foo 2019, May 2018",
    "Image capture: \u017fep 2019 then Nov 2020",
    "Septembers 2019 May 2020",
    "May\x1c2019",
    "May\u200b2019",
    "May \u0662\u0660\u0661\u0669",
    "Image capture: May \U0001d7d0\U0001d7ce\U0001d7cf\U0001d7d7",
]

TEMPLATES = [GOOGLE["url"], GOOGLE["pano_url"], "{lat}|{lon}|{heading}|{pitch}|{fov}|{pano_id}|{{x}}"]
PANO_IDS: list[str | None] = [
    None,
    "AbCdEfGhIjKlMnOpQrStUv",
    "abcdefgh",
    "abcdefg",
    "a" * 128,
    "a" * 129,
    "x&q=secret words",
    "ab_cd-ef",
    "ab+cdefgh",
    "\u00e9bcdefgh",
]


def rand_float(rng: random.Random) -> float:
    return rng.choice(
        [
            rng.uniform(-180, 360),
            rng.uniform(-1, 1) * 10 ** rng.randint(-12, 2),
            rng.choice([0.0, -0.0, 0.125, 0.375, 2.5, -2.5, 0.005, 1e-9, -1e-9, 89.99999995, 359.995]),
            round(rng.uniform(-90, 90), rng.randint(0, 8)),
        ]
    )


def parse_cases(rng: random.Random, k: int) -> dict[str, Any]:
    urls = [*FIXED_URLS, *(rand_url(rng) for _ in range(400 * k))]
    texts = [*FIXED_TEXTS, *(rand_text(rng) for _ in range(500 * k))]
    addresses = []
    for _ in range(150 * k):
        template = rng.choice(TEMPLATES)
        cam = [rand_float(rng) for _ in range(4)]
        fov = rng.choice([rand_float(rng), fov_for_zoom(rng.uniform(1, 8))])
        pano = rng.choice(PANO_IDS)
        try:
            out: str | None = view_url(
                template, lat=cam[0], lon=cam[1], heading=cam[2], pitch=cam[3], fov=fov, pano_id=pano
            )
        except ValueError:
            out = None
        addresses.append(
            {"template": template, "camera": [r(c) for c in cam], "fov": r(fov), "pano_id": pano, "url": out}
        )
    zooms = [1.0, 2.0, 8.0, 1.5, 0.1, 0.01, 100.0, *(rng.uniform(1, 8) for _ in range(50 * k))]
    geometry = []
    for _ in range(200 * k):
        a = [rng.uniform(-90, 90), rng.uniform(-180, 180), rng.uniform(-90, 90), rng.uniform(-180, 180)]
        if rng.random() < 0.2:
            a[2], a[3] = a[0] + rng.uniform(-1e-3, 1e-3), a[1] + rng.uniform(-1e-3, 1e-3)
        bearing, metres = rand_float(rng), rng.choice([rng.uniform(0, 200), 10.0, 15.0, 30.0, 0.0])
        lat, lon = destination(a[0], a[1], bearing, metres)
        geometry.append(
            {
                "points": [r(x) for x in a],
                "bearing": r(bearing),
                "metres": r(metres),
                "distance_m": r(distance_m(*a)),
                "bearing_deg": r(bearing_deg(*a)),
                "destination": [r(lat), r(lon)],
                "turn_deg": r(turn_deg(a[1], a[3])),
                "round1": r(round(distance_m(*a), 1)),
            }
        )
    sweeps = []
    for _ in range(60 * k):
        h = rng.choice([rng.uniform(0, 360), 0, 360, 359.9, 350.0, 10.0])
        n = rng.randint(1, 8)
        sweeps.append({"heading": r(h), "count": n, "headings": [r(x) for x in sweep_headings(h, n)]})
    rounds = [
        rng.choice([rng.uniform(0, 1000), rng.randint(0, 1000) / 20, rng.randint(0, 100) + 0.05])
        for _ in range(200 * k)
    ]
    return {
        "states": [state_of(u) for u in urls],
        "dates": [
            {"text": t, "any": capture_date(t), "labelled": capture_date(t, labelled_only=True)}
            for t in texts
        ],
        "addresses": addresses,
        "zooms": [{"zoom": r(z), "fov": r(fov_for_zoom(z))} for z in zooms],
        "geometry": geometry,
        "sweeps": sweeps,
        "rounds": [{"x": r(x), "round1": r(round(x, 1))} for x in rounds],
    }


# ---------- inputs ----------

VALUES: list[Any] = [
    0,
    1,
    -1,
    45,
    90,
    -90,
    91,
    -91,
    180,
    -180,
    181,
    360,
    361,
    8,
    9,
    20,
    21,
    5,
    4,
    100,
    101,
    0.5,
    1.5,
    89.9999,
    90.0000001,
    -0.0,
    1e300,
    -1e300,
    2**63,
    2**64 - 1,
    -(2**63),
    "45",
    " 45 ",
    "4_5",
    "45.0",
    "1e1",
    "abc",
    "",
    "inf",
    "nan",
    "-inf",
    "0x10",
    "\u0664\u0665",
    True,
    False,
    None,
    [],
    {},
    [1],
    "google",
    "Google",
    "yandex",
]
FIELDS = ["source", "lat", "lon", "heading", "pitch", "zoom", "steps", "step_m", "bearing", "sweep"]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "x", 1, {}, {"lat": 0}, {"lon": 0}, {"lat": 0, "lon": 0, "extra": "x"}]
    cases.append({"lat": 48.858, "lon": 2.294})
    cases.append({"lat": 48.858, "lon": 2.294, "heading": 0, "pitch": 0, "zoom": 1, "step_m": 15})
    cases.append({"lat": 0, "lon": 0, "source": "https://example.org/"})
    for name in FIELDS:
        for value in VALUES:
            cases.append({"lat": 1.0, "lon": 2.0, name: value})
    for _ in range(300 * k):
        case: dict[str, Any] = {}
        for name in FIELDS:
            if rng.random() < (0.9 if name in ("lat", "lon") else 0.35):
                case[name] = rng.choice([*VALUES, rng.uniform(-200, 400), rng.randint(-5, 30)])
        cases.append(case)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = StreetViewInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- runs ----------

START = (48.8580, 2.2940)
CONSENT = ['button:has-text("Reject all")', 'button:has-text("Accept all")']
CHALLENGE = ["#captcha-form", "text=/detected unusual traffic/i"]
DATES = ["May 2019", "Sept. 2022", "jul 2014", "Foo 2019", "Nov 2023"]


def make_road(
    rng: random.Random | None,
    count: int = 40,
    *,
    gap_m: float = 10,
    bearing: float = 90,
    bend_at: int | None = None,
    bend_to: float = 0,
    start: tuple[float, float] = START,
    odd: bool = False,
) -> list[dict[str, Any]]:
    """Panoramas along a road. `odd`: some are visitors' spheres, and some ids aren't plain tokens."""
    panos = []
    lat, lon = start
    way = bearing
    for n in range(count):
        if n == bend_at:
            way = bend_to
        if n:
            lat, lon = destination(lat, lon, way, gap_m)
        url_id = f"FixturePano{n:011d}"
        contributed = False
        if odd and rng is not None:
            if rng.random() < 0.25:
                url_id = f"Fixture%2BPano{n:05d}"
            if rng.random() < 0.25:
                contributed = True
        date = DATES[n % len(DATES)] if rng is None else rng.choice(DATES)
        panos.append(
            {
                "url_id": url_id,
                "id": url_id.replace("%2B", "+"),
                "lat": lat,
                "lon": lon,
                "date": date,
                "contributed": contributed,
            }
        )
    return panos


def scenario(**kw: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "reach_m": 30.0,
        "lag": 0,
        "refine": False,
        "never_loaded": False,
        "date_style": "footer",
        "settle_shots": 2,
        "no_pano_style": "street",
        "consent_at": None,
        "challenge_at": None,
        "operator": "solve",
        "fail_at": None,
        "cancel_at": None,
    }
    base.update(kw)
    return base


class Locator:
    def __init__(self, page: StandIn, selector: str) -> None:
        self.page, self.selector = page, selector

    @property
    def first(self) -> Locator:
        return self

    async def is_visible(self) -> bool:
        return self.page.visible(self.selector)

    async def click(self) -> None:
        self.page.click(self.selector)

    async def all_inner_texts(self) -> list[str]:
        return self.page.texts(self.selector)

    async def inner_text(self) -> str:
        return self.page.text(self.selector)


class StandIn:
    """The stand-in viewer page. Its state changes with the calls made (never with time), so the
    Rust stand-in (tests/common) can answer the same calls the same way."""

    def __init__(self, sc: dict[str, Any], panos: list[dict[str, Any]], holder: dict[str, Any]) -> None:
        self.sc, self.panos, self.holder = sc, panos, holder
        self.trace: list[str] = []
        self.mode = "blank"
        self.requested = "about:blank"
        self.settled = "about:blank"
        self.refined = "about:blank"
        self.pano: dict[str, Any] | None = None
        self.reads = 0
        self.shots = 0
        self.text_calls = 0
        self.gotos = 0
        self.consent_done = False
        self.solved = False

    # -- what the page shows --

    def _current(self) -> str:
        if self.mode == "consent":
            return "https://consent.google.com/m?continue=x"
        if self.mode == "challenge":
            return "https://www.google.com/sorry/index?continue=x"
        if self.mode == "blank":
            return "about:blank"
        if self.reads <= self.sc["lag"]:
            return self.requested
        if self.sc["refine"] and self.pano is not None and self.reads > self.sc["lag"] + 2:
            return self.refined
        return self.settled

    @property
    def url(self) -> str:
        self.trace.append("url")
        if self.mode == "viewer":
            self.reads += 1
        return self._current()

    def _settled_view(self) -> bool:
        return self.mode == "viewer" and self.reads > self.sc["lag"] and self.pano is not None

    def visible(self, selector: str) -> bool:
        self.trace.append(f"visible {selector}")
        if self.mode == "consent":
            return selector in CONSENT
        if self.mode == "challenge":
            return selector in CHALLENGE
        if self._settled_view():
            if selector == GOOGLE["picture"]:
                return True
            if selector == GOOGLE["loaded"]:
                return not self.sc["never_loaded"]
        return False

    def click(self, selector: str) -> None:
        self.trace.append(f"click {selector}")
        if self.mode == "consent" and selector in CONSENT:
            self.consent_done = True
            self.mode = "viewer"
            return
        raise ERROR_CLASSES["Timeout"](f"nothing to click: {selector}")

    def texts(self, selector: str) -> list[str]:
        self.trace.append(f"texts {selector}")
        self.text_calls += 1
        if not self._settled_view():
            return []
        assert self.pano is not None
        date, style = self.pano["date"], self.sc["date_style"]
        if style == "late" and self.text_calls <= 4:
            return []
        if style in ("footer", "late"):
            if selector == '[role="contentinfo"]':
                return [f"Image capture: {date} \u00a9 2026 Google Global Terms"]
            if selector == '[role="navigation"]':
                return [f"Seine\nGoogle Street View\n{date}"]
        if style == "title":
            if selector == '[role="contentinfo"]':
                return ["\u00a9 2026 Google", "Report a problem"]
            if selector == '[role="navigation"]':
                return [f"Seine\nGoogle Street View\n{date}"]
        return []

    def text(self, selector: str) -> str:
        self.trace.append(f"text {selector}")
        if not self._settled_view():
            return ""
        assert self.pano is not None
        style = self.sc["date_style"]
        if style == "body":
            return f"Paris\nCaptured on {self.pano['date']}\nmore"
        if style == "plain":
            return f"Paris\n{self.pano['date']}"
        return "Paris"

    # -- what the adapter does to it --

    async def goto(self, url: str, wait_until: str = "load") -> None:
        self.trace.append(f"goto {wait_until} {url}")
        self.gotos += 1
        if self.sc["cancel_at"] == self.gotos:
            self.holder["ctx"].cancelled.set()
        if self.sc["fail_at"] == self.gotos:
            raise ERROR_CLASSES["SourceUnavailable"](f"net::ERR_CONNECTION_RESET at {url}")
        self.requested, self.reads, self.shots, self.text_calls = url, 0, 0, 0
        query = dict(pair.split("=", 1) for pair in url.split("?", 1)[1].split("&"))
        lat, lon = (float(v) for v in query["viewpoint"].split(","))
        pinned = next((p for p in self.panos if p["id"] == query.get("pano")), None)
        self.pano = pinned or self._nearest(lat, lon)
        if self.pano is None:
            if self.sc["no_pano_style"] == "map":
                self.settled = f"https://www.google.com/maps/@{lat:.7f},{lon:.7f},17z?entry=ttu"
            else:
                self.settled = (
                    f"https://www.google.com/maps/@{lat:.7f},{lon:.7f},0a,90y,{query['heading']}h,90t"
                    "/data=!3m3!1e1!3m1!6shttps:%2F%2Fx?hl=en"
                )
        else:
            p = self.pano
            tilt = f"{float(query['pitch']) + 90:.2f}"
            made_by = 10 if p["contributed"] else 0
            data = f"!3m6!1e1!3m4!1s{p['url_id']}!2e{made_by}!7i13312!8i6656?hl=en"
            tail = f"{query['fov']}y,{query['heading']}h,{tilt}t/data={data}"
            self.settled = f"https://www.google.com/maps/@{p['lat']:.7f},{p['lon']:.7f},3a,{tail}"
            self.refined = f"https://www.google.com/maps/@{p['lat'] + 1e-6:.7f},{p['lon']:.7f},3a,{tail}"
        if self.sc["consent_at"] == self.gotos and not self.consent_done:
            self.mode = "consent"
        elif (
            self.sc["challenge_at"] is not None and self.gotos >= self.sc["challenge_at"] and not self.solved
        ):
            self.mode = "challenge"
        else:
            self.mode = "viewer"

    def _nearest(self, lat: float, lon: float) -> dict[str, Any] | None:
        best = min(self.panos, key=lambda p: distance_m(lat, lon, p["lat"], p["lon"]), default=None)
        if best is None or distance_m(lat, lon, best["lat"], best["lon"]) > self.sc["reach_m"]:
            return None
        return best

    def locator(self, selector: str) -> Locator:
        return Locator(self, selector)

    async def evaluate(self, script: str, arg: Any) -> bool:
        self.trace.append(f"evaluate {hashlib.sha256(script.encode()).hexdigest()[:16]} {json.dumps(arg)}")
        return True

    async def screenshot(self, *, type: str, quality: int) -> bytes:
        self.trace.append(f"screenshot {type} {quality}")
        self.shots += 1
        n = self.shots if self.sc["settle_shots"] is None else min(self.shots, self.sc["settle_shots"])
        return f"{type}:{quality}:{self._current()}:{n}".encode()

    def operator(self, action: str) -> None:
        self.trace.append(f"operator {action}")
        if action == "solve":
            self.solved = True
            if self.mode == "challenge":
                self.mode = "viewer"
                self.reads = 0
        elif action == "cancel":
            self.holder["ctx"].cancelled.set()


class Instant:
    """A time on the virtual clock, kept exactly (as decimal fractions of a second): Rust's paused
    tokio clock adds exact durations, and the reference's waits meet some limits exactly
    (25 polls of 0.4 s = the 10 s hand-off settle), where float sums would land either side."""

    def __init__(self, at: Fraction) -> None:
        self.at = at

    @staticmethod
    def _of(other: Any) -> Fraction:
        return other.at if isinstance(other, Instant) else Fraction(repr(float(other)))

    def __add__(self, other: Any) -> Instant:
        return Instant(self.at + self._of(other))

    __radd__ = __add__

    def __sub__(self, other: Any) -> Instant:
        return Instant(self.at - self._of(other))

    def __lt__(self, other: Any) -> bool:
        return self.at < self._of(other)

    def __le__(self, other: Any) -> bool:
        return self.at <= self._of(other)

    def __gt__(self, other: Any) -> bool:
        return self.at > self._of(other)

    def __ge__(self, other: Any) -> bool:
        return self.at >= self._of(other)

    def __bool__(self) -> bool:
        return True  # a real monotonic time is never 0.0, which `none_since or now` would skip


class Clock:
    def __init__(self) -> None:
        self.now = Instant(Fraction(1000))

    def monotonic(self) -> Instant:
        return self.now

    async def sleep(self, seconds: float) -> None:
        self.now = self.now + seconds
        await asyncio.sleep(0)

    def elapsed(self) -> float:
        return float(self.now.at - 1000)


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    sc = case["scenario"]
    holder: dict[str, Any] = {}
    page = StandIn(sc, case["panos"], holder)
    clock = Clock()
    adapter.time = SimpleNamespace(monotonic=clock.monotonic)  # type: ignore[attr-defined]
    adapter.asyncio = SimpleNamespace(sleep=clock.sleep, CancelledError=asyncio.CancelledError)  # type: ignore[attr-defined]
    timeouts: list[int] = []

    async def operator(_reason: str) -> None:
        page.operator(sc["operator"])

    browser = SimpleNamespace(page=page, profile="geo_streetview/0", browser_version=case["browser_version"])
    ctx = FakeContext(ADAPTER, browser=browser, config=case["config"], on_handoff=operator)  # type: ignore[arg-type]
    holder["ctx"] = ctx
    plain_needs_human = ctx.needs_human

    async def needs_human(reason: str, timeout_s: int = 600) -> None:
        timeouts.append(timeout_s)
        await plain_needs_human(reason, timeout_s)

    ctx.needs_human = needs_human  # type: ignore[method-assign]
    inp = StreetViewInput.model_validate(case["input"])
    out: dict[str, Any] = {**case}
    try:
        summary = await ADAPTER.run(ctx, inp)
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    except asyncio.CancelledError:
        out["summary"] = None
        out["error"] = {"class": "CancelledError", "message": ""}
    out["trace"] = page.trace
    out["results"] = [res.model_dump(mode="json") for res in ctx.results]
    out["captures"] = [{k: v for k, v in c.items() if k != "data"} for c in ctx.captures]
    out["progress"] = [list(p) for p in ctx.progress_calls]
    out["handoffs"] = ctx.handoffs
    out["handoff_timeouts"] = timeouts
    out["logs"] = [[level, event, fields] for level, event, fields in ctx.log.lines]
    out["tokens"] = ctx.tokens
    out["elapsed_s"] = clock.elapsed()
    return out


CONFIG = {"max_steps": 12, "max_loads": 40}


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    road = make_road(None)
    off = destination(*START, 0, 8)
    far = destination(*START, 0, 500)
    at = {"lat": START[0], "lon": START[1]}
    cases: list[dict[str, Any]] = []

    def add(
        inp: dict[str, Any],
        sc: dict[str, Any] | None = None,
        *,
        panos: list[Any] | None = None,
        config: dict[str, Any] | None = None,
        version: str | None = "chromium 140.0.7339.16",
    ) -> None:
        cases.append(
            {
                "input": inp,
                "scenario": sc or scenario(),
                "panos": road if panos is None else panos,
                "config": CONFIG if config is None else config,
                "browser_version": version,
            }
        )

    # The reference's own tests.
    add({"lat": off[0], "lon": off[1], "heading": 120, "pitch": -5, "zoom": 2})
    add(at)
    add({**at, "heading": 80, "steps": 3, "step_m": 20, "sweep": 2})
    add({**at, "heading": 90, "steps": 20, "step_m": 10}, config={"max_steps": 2, "max_loads": 40})
    add(
        {**at, "heading": 90, "steps": 20, "step_m": 10, "sweep": 4}, config={"max_steps": 12, "max_loads": 6}
    )
    add({**at, "heading": 90, "steps": 10, "step_m": 10}, panos=make_road(None, 3))
    add({"lat": far[0], "lon": far[1], "steps": 3, "sweep": 4})
    add(at, scenario(consent_at=1))
    add(at, scenario(challenge_at=1))
    add(at, scenario(challenge_at=1, operator="nothing"))
    add({**at, "heading": 45, "pitch": 10, "zoom": 3, "steps": 1, "sweep": 3})
    # More of what the viewer can do.
    add(at, scenario(challenge_at=1, operator="cancel"))
    add({**at, "steps": 3, "heading": 90}, scenario(challenge_at=3))
    add(at, scenario(never_loaded=True))
    add(at, scenario(lag=3))
    add({**at, "sweep": 3}, scenario(lag=2, refine=True))
    for style in ["footer", "title", "body", "plain", "late", "none"]:
        add({**at, "sweep": 2}, scenario(date_style=style))
    for shots in [None, 1, 3, 20]:
        add(at, scenario(settle_shots=shots))
    add({"lat": far[0], "lon": far[1], "steps": 2}, scenario(no_pano_style="map"))
    add({**at, "steps": 4, "sweep": 3, "heading": 90}, panos=make_road(rng, 30, odd=True))
    add({**at, "steps": 3, "heading": 90}, scenario(fail_at=2))
    add({**at, "steps": 5, "sweep": 2, "heading": 90}, scenario(cancel_at=3))
    add({**at, "steps": 5, "heading": 90}, scenario(cancel_at=1))
    add({**at, "steps": 6, "heading": 90, "bearing": 90}, panos=make_road(None, 20, bend_at=3, bend_to=150))
    add({**at, "steps": 6, "heading": 90}, panos=make_road(None, 20, bend_at=3, bend_to=200))
    add({**at, "steps": 4, "heading": 270, "bearing": 270})
    add({**at, "steps": 4, "heading": 90, "step_m": 5}, scenario(reach_m=2.0))
    add({**at, "steps": 3}, config={"max_steps": 12, "max_loads": 0})
    add({**at, "steps": 3}, config={"max_steps": 12, "max_loads": 1})
    add({**at, "steps": 3, "sweep": 2}, config={"max_steps": 0, "max_loads": 40})
    add(at, version=None)
    add({**at, "steps": 2}, panos=[])
    # Random roads, inputs and viewers.
    for _ in range(40 * k):
        count = rng.randint(0, 25)
        panos = make_road(
            rng,
            count,
            gap_m=rng.choice([5.0, 10.0, 15.0, 25.0, 40.0]),
            bearing=rng.uniform(0, 360),
            bend_at=rng.choice([None, rng.randint(0, max(count, 1))]),
            bend_to=rng.uniform(0, 360),
            odd=rng.random() < 0.3,
        )
        inp: dict[str, Any] = {
            "lat": START[0] + rng.uniform(-3e-4, 3e-4),
            "lon": START[1] + rng.uniform(-3e-4, 3e-4),
        }
        for name, make in [
            ("heading", lambda: rng.uniform(0, 360)),
            ("pitch", lambda: rng.uniform(-90, 90)),
            ("zoom", lambda: rng.uniform(1, 8)),
            ("steps", lambda: rng.randint(0, 8)),
            ("step_m", lambda: rng.choice([5, 10, 15.5, 30, 100])),
            ("bearing", lambda: rng.choice([None, rng.uniform(0, 360)])),
            ("sweep", lambda: rng.randint(1, 4)),
        ]:
            if rng.random() < 0.6:
                inp[name] = make()
        sc = scenario(
            reach_m=rng.choice([10.0, 30.0, 60.0]),
            lag=rng.choice([0, 0, 1, 4]),
            refine=rng.random() < 0.2,
            never_loaded=rng.random() < 0.05,
            date_style=rng.choice(["footer", "footer", "title", "body", "plain", "late", "none"]),
            settle_shots=rng.choice([1, 2, 2, 4, None]),
            no_pano_style=rng.choice(["street", "map"]),
            consent_at=rng.choice([None, None, None, 1, 2]),
            challenge_at=rng.choice([None, None, None, None, 1, 3]),
            operator=rng.choice(["solve", "solve", "nothing", "cancel"]),
            fail_at=rng.choice([None] * 8 + [1, 3]),
            cancel_at=rng.choice([None] * 8 + [2, 4]),
        )
        config = {"max_steps": rng.choice([12, 3, 0]), "max_loads": rng.choice([40, 40, 8, 3])}
        add(inp, sc, panos=panos, config=config)
    return cases


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    adapter.pause = _no_pause  # type: ignore[attr-defined]
    parse = parse_cases(rng, k)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "unicode.json": dump(unicode_tables()),
        "parse.json": dump(parse),
        "inputs.json": dump({"schema": StreetViewInput.model_json_schema(), "cases": inputs}),
        "runs.json": dump(runs),
    }


async def _no_pause(*_a: float) -> None:
    return None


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
            sys.stderr.write(f"stale geo_streetview fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
