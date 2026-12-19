"""Parity fixtures for the `heimdall-adapter-geo-suncalc` crate (card A15, ADR-0043), written by the
Python reference adapter `heimdall/adapters/geo_suncalc/` and its `solar` module.

The Rust tests in `adapters/heimdall-adapter-geo-suncalc/tests/parity.rs` read what this writes and
must agree with it, double for double. Run it from the repository root, on Python 3.12 as the
backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/geo_suncalc_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

The numbers come from glibc's libm through CPython's `math`, as the Rust crate's come from the same
libm; both sides must run on the same platform (x86-64 Linux, glibc).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `GEO_SUNCALC_PARITY_DIR` at
DIR to run the Rust tests on them). Without it every value is made up and the seed is fixed, so a
rerun writes the same files.

What it writes:
- `inputs.json`: `SunInput.model_json_schema()`, and raw job inputs with pydantic's verdict:
  `model_dump(mode="json")` when accepted, the errors' `loc` and `msg` when refused.
- `solar.json`: `solar.sun_position`, `subsolar`, `julian_day`, `refraction_deg`,
  `apparent_to_geometric`, `destination`, `angle_diff`, `elevation_from_ratio`, the adapter's
  `sample` and `solar_noon` on made-up places, times and angles.
- `runs.json`: runs of the adapter on `FakeContext` in the three modes under made-up inputs and
  configs: the result (`model_dump(mode="json")`), progress calls, rate tokens, and the summary or
  the error's class and message (what escapes uncaught as `InternalError`, `"<Type>: <text>"`).
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import sys
from datetime import UTC, date, datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.geo_suncalc import ADAPTER, solar
from heimdall.adapters.geo_suncalc.adapter import SunInput, sample, solar_noon
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-geo-suncalc" / "tests" / "fixtures"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def iso(t: datetime) -> str:
    return t.isoformat()


def rand_time(rng: random.Random, lo_year: int = 1800, hi_year: int = 2200) -> datetime:
    """An aware time with a random offset (whole minutes, within ±14 h) and microseconds."""
    start = datetime(lo_year, 1, 1, tzinfo=UTC)
    span = (datetime(hi_year, 1, 1, tzinfo=UTC) - start).total_seconds()
    t = start + timedelta(seconds=rng.uniform(0, span))
    if rng.random() < 0.5:
        t = t.replace(microsecond=0)
    offset = timedelta(
        minutes=rng.choice([0, 0, 60, -300, 330, 345, 720, 780, 840, -600, -720, rng.randint(-840, 840)])
    )
    return t.astimezone(timezone(offset))


# ---------- inputs ----------

FLOATS = [
    0,
    0.0,
    -0.0,
    1,
    1.5,
    -1,
    45,
    90,
    90.0000001,
    -90,
    -90.0000001,
    180,
    -180,
    180.5,
    359.999,
    360,
    1000,
    1000.5,
    0.999,
    1e-300,
    1e300,
    "12.5",
    " 3 ",
    "1_0",
    "nan",
    "inf",
    "-inf",
    "abc",
    "",
    True,
    False,
    [],
    {},
    2**63,
]
TIMES = [
    "2025-06-21T15:00:00Z",
    "2025-06-21T15:00:00+02:00",
    "2025-06-21T15:00:00.123456-07:30",
    "2025-06-21 15:00:00Z",
    "2025-06-21T15:00:00",
    "2025-06-21",
    "2025-06-21T15:00Z",
    "1700000000",
    1700000000,
    1700000000.5,
    0,
    -1,
    "0001-01-01T00:00:00+01:00",
    "9999-12-31T23:59:59-05:00",
    "2025-13-01T00:00:00Z",
    "not a time",
    "",
    3.5e10,
    True,
    [],
    {},
]
BOOLS = [True, False, 0, 1, 2, 1.0, 1.5, "true", "no", "yes", "", None, [], 2**63]
MODES = ["position", "times", "latitudes", "Position", "", 1, True, [], {}]

FIELDS: dict[str, list[Any]] = {
    "mode": MODES,
    "latitude": FLOATS,
    "longitude": FLOATS,
    "time": TIMES,
    "time_from": TIMES,
    "time_to": TIMES,
    "local_noon": BOOLS,
    "shadow_bearing_deg": FLOATS,
    "sun_azimuth_deg": FLOATS,
    "azimuth_tolerance_deg": FLOATS,
    "shadow_ratio": FLOATS,
    "ratio_tolerance": FLOATS,
    "sun_elevation_deg": FLOATS,
    "elevation_tolerance_deg": FLOATS,
}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "position", 1, True, {}, {"mode": "position", "extra": "ignored"}]
    for name, values in FIELDS.items():
        for value in [*values, None]:
            cases.append({"mode": "position", name: value})
    cases.append({"mode": "times", "shadow_bearing_deg": 10, "sun_azimuth_deg": 190})
    cases.append({"mode": "times", "shadow_ratio": 1, "sun_elevation_deg": 30})
    cases.append(
        {
            "mode": "times",
            "shadow_bearing_deg": 10,
            "sun_azimuth_deg": 190,
            "shadow_ratio": 1,
            "sun_elevation_deg": 30,
        }
    )
    cases.append({"mode": "times", "shadow_bearing_deg": 10, "sun_azimuth_deg": 190, "latitude": 100})
    for _ in range(300 * k):
        raw: dict[str, Any] = {}
        for name, values in FIELDS.items():
            if rng.random() < (0.9 if name == "mode" else 0.3):
                raw[name] = rng.choice([*values, None])
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = SunInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- solar ----------


def crash(e: Exception) -> str:
    return f"{type(e).__name__}: {e}"


def solar_cases(rng: random.Random, k: int) -> dict[str, Any]:
    positions = []
    for i in range(1500 * k):
        lat = rng.choice(
            [rng.uniform(-90, 90), rng.uniform(-90, 90), 90.0, -90.0, 0.0, round(rng.uniform(-90, 90), 2)]
        )
        lon = rng.choice([rng.uniform(-180, 180), rng.uniform(-180, 180), 180.0, -180.0, 0.0])
        t = rand_time(rng) if i % 10 else rand_time(rng, 2, 9998)
        p = solar.sun_position(lat, lon, t)
        s = solar.subsolar(t)
        positions.append(
            {
                "lat": lat,
                "lon": lon,
                "time": iso(t),
                "julian_day": solar.julian_day(t),
                "position": [
                    p.azimuth_deg,
                    p.elevation_deg,
                    p.geometric_elevation_deg,
                    p.declination_deg,
                    p.equation_of_time_min,
                    p.solar_time_min,
                ],
                "subsolar": [s.declination_deg, s.equation_of_time_min, s.latitude, s.longitude],
                "sample": sample(lat, lon, t).model_dump(mode="json"),
            }
        )
    heights = [
        85.0,
        85.0000001,
        84.9999,
        5.0,
        5.0000001,
        4.99999,
        -0.575,
        -0.5749,
        -0.5751,
        0.0,
        -0.0,
        90.0,
        -90.0,
        -89.9,
        1e-9,
        -1e-9,
    ]
    heights += [rng.uniform(-90, 90) for _ in range(500 * k)] + [rng.uniform(-2, 10) for _ in range(500 * k)]
    refraction = [[h, solar.refraction_deg(h), solar.apparent_to_geometric(h)] for h in heights]
    destinations = []
    for _ in range(800 * k):
        lat, lon = rng.uniform(-90, 90), rng.uniform(-180, 180)
        bearing = rng.choice([rng.uniform(0, 360), 0.0, 90.0, 180.0, 270.0, rng.uniform(-720, 720)])
        dist = rng.choice([rng.uniform(0, 5000), rng.uniform(0, 2e7), 5000.0, 0.0, -5000.0])
        destinations.append([lat, lon, bearing, dist, list(solar.destination(lat, lon, bearing, dist))])
    angles = []
    for _ in range(500 * k):
        a, b = rng.uniform(-720, 720), rng.uniform(-720, 720)
        angles.append([a, b, solar.angle_diff(a, b)])
    ratios = [
        [r, solar.elevation_from_ratio(r)]
        for r in [1e-300, 1e-9, 0.5, 1.0, 1000.0] + [rng.uniform(0, 1000) for _ in range(200 * k)]
    ]
    noons = []
    for i in range(400 * k):
        if i < 4:
            day = [date(1, 1, 1), date(9999, 12, 31), date(1, 1, 1), date(9999, 12, 31)][i]
            lon = [179.0, -179.0, -179.0, 179.0][i]
        else:
            day = date.fromordinal(rng.randint(date(1700, 1, 1).toordinal(), date(2300, 1, 1).toordinal()))
            lon = rng.choice(
                [rng.uniform(-180, 180), 180.0, -180.0, 0.0, 7.5, -7.5, round(rng.uniform(-180, 180), 4)]
            )
        try:
            noons.append([day.isoformat(), lon, iso(solar_noon(day, lon))])
        except (OverflowError, ValueError) as e:
            noons.append([day.isoformat(), lon, {"crash": crash(e)}])
    return {
        "positions": positions,
        "refraction": refraction,
        "destinations": destinations,
        "angle_diff": angles,
        "elevation_from_ratio": ratios,
        "solar_noon": noons,
    }


# ---------- runs ----------

PLACES = [
    (48.8584, 2.2945),
    (-33.8568, 151.2153),
    (1.8721, -157.4278),
    (64.1466, -21.9426),
    (-18.1416, 178.4419),
    (-13.8333, -171.7667),
    (78.2232, 15.6267),  # Svalbard: midnight sun and polar night
    (-77.8463, 166.6683),
    (0.0, 0.0),
    (90.0, 0.0),
    (-90.0, 180.0),
]
CONFIGS: list[dict[str, Any] | None] = [
    None,
    {"max_days": 366, "max_windows": 50, "line_km": 5},
    {"max_days": 1, "max_windows": 1, "line_km": 0.5},
    {"max_days": 2.5, "max_windows": 0, "line_km": -3},
    {"max_days": 0.5, "max_windows": -1, "line_km": 1e3},
    {"max_days": "2", "max_windows": "3", "line_km": "2.5"},
    {"max_days": 1.000001, "max_windows": 2.9, "line_km": True},
    {"max_days": "abc"},
    {"max_windows": "3.0"},
    {"line_km": None},
    {"max_windows": None},
    {"max_days": 1e10},
    {"max_days": 1.5e9},
    {"max_days": float("nan")},  # dropped from JSON below
    {},
]


def shadow(lat: float, lon: float, t: datetime) -> tuple[float, float]:
    import math

    p = solar.sun_position(lat, lon, t)
    return (p.azimuth_deg + 180.0) % 360.0, 1.0 / math.tan(
        math.radians(p.elevation_deg)
    ) if p.elevation_deg > 0 else 1.0


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(inp: dict[str, Any], config: dict[str, Any] | None = None) -> None:
        cases.append({"input": inp, "config": config})

    t0 = datetime(2025, 6, 21, 15, 0, tzinfo=UTC)
    # The Python tests' runs.
    add({"mode": "position", "latitude": 48.8584, "longitude": 2.2945, "time": iso(t0)})
    add({"mode": "position", "latitude": 51.5, "longitude": 0.0, "time": "2025-01-01T00:00:00Z"})
    add({"mode": "position", "latitude": 0, "time": "2025-01-01T00:00:00Z"})
    add({"mode": "position"})
    add(
        {
            "mode": "times",
            "latitude": 0,
            "longitude": 0,
            "time_from": "2025-01-01T00:00:00Z",
            "time_to": "2026-02-05T00:00:00Z",
            "shadow_ratio": 1,
        }
    )
    add(
        {
            "mode": "times",
            "latitude": 0,
            "longitude": 0,
            "time_from": "2025-01-01T00:00:00Z",
            "time_to": "2025-01-02T00:00:00Z",
        }
    )
    add(
        {
            "mode": "times",
            "latitude": 0,
            "longitude": 0,
            "time_from": "2025-01-02T00:00:00Z",
            "time_to": "2025-01-01T00:00:00Z",
            "shadow_ratio": 1,
        }
    )
    add(
        {
            "mode": "times",
            "latitude": 0,
            "longitude": 0,
            "time_from": "2025-01-01T00:00:00Z",
            "time_to": "2025-01-01T00:00:00Z",
            "shadow_ratio": 1,
        }
    )
    add({"mode": "latitudes", "time": "2025-01-01T00:00:00Z", "shadow_bearing_deg": 10})
    add({"mode": "latitudes", "shadow_ratio": 1})
    add({"mode": "times", "shadow_ratio": 1})
    for lat, lon, t in [
        (48.8584, 2.2945, datetime(2025, 6, 21, 15, 7, tzinfo=UTC)),
        (-33.8568, 151.2153, datetime(2025, 1, 15, 22, 41, tzinfo=UTC)),
        (1.8721, -157.4278, datetime(2025, 7, 31, 20, 23, tzinfo=UTC)),
        (64.1466, -21.9426, datetime(2025, 12, 21, 13, 52, tzinfo=UTC)),
    ]:
        bearing, ratio = shadow(lat, lon, t)
        add(
            {
                "mode": "times",
                "latitude": lat,
                "longitude": lon,
                "time_from": iso(t - timedelta(days=1)),
                "time_to": iso(t + timedelta(days=1)),
                "shadow_bearing_deg": round(bearing) % 360,
                "shadow_ratio": round(ratio, 2),
                "ratio_tolerance": 0.05,
            }
        )
    for lat, lon, offset in ((-18.1416, 178.4419, "+12:00"), (-13.8333, -171.7667, "+13:00")):
        local = datetime.fromisoformat(f"2026-04-10T08:30:00{offset}")
        bearing, ratio = shadow(lat, lon, local)
        add(
            {
                "mode": "times",
                "latitude": lat,
                "longitude": lon,
                "time_from": f"2026-04-10T00:00:00{offset}",
                "time_to": f"2026-04-10T23:59:00{offset}",
                "shadow_bearing_deg": bearing,
                "shadow_ratio": ratio,
            }
        )
    _, ratio = shadow(51.5007, -0.1246, datetime(2025, 3, 20, 9, 0, tzinfo=UTC))
    add(
        {
            "mode": "times",
            "latitude": 51.5007,
            "longitude": -0.1246,
            "time_from": "2025-03-20T00:00:00Z",
            "time_to": "2025-03-20T23:59:00Z",
            "shadow_ratio": ratio,
        }
    )
    _, ratio = shadow(48.8584, 2.2945, datetime(2025, 9, 1, 11, 0, tzinfo=UTC))
    add(
        {
            "mode": "latitudes",
            "longitude": 2.2945,
            "time": "2025-09-01T11:00:00Z",
            "shadow_ratio": ratio,
            "ratio_tolerance": 0.02,
        }
    )
    noon = solar_noon(date(2024, 6, 21), 18.4241)
    elev = solar.sun_position(-33.9249, 18.4241, noon).elevation_deg
    for lon_in in (None, 18.4241):
        add(
            {
                "mode": "latitudes",
                "time": "2024-06-21T12:00:00Z",
                "longitude": lon_in,
                "local_noon": True,
                "sun_elevation_deg": elev,
                "elevation_tolerance_deg": 0.5,
            }
        )
    _, ratio = shadow(35.6762, 139.6503, datetime(2025, 5, 5, 2, 0, tzinfo=UTC))
    add({"mode": "latitudes", "time": "2025-05-05T02:00:00Z", "shadow_ratio": ratio})
    # Years at the edges: Python's OverflowError escapes.
    add({"mode": "position", "latitude": 1, "longitude": 1, "time": "0001-01-01T00:00:00+01:00"})
    add({"mode": "latitudes", "time": "0001-01-01T00:00:00+01:00", "shadow_ratio": 1})
    add(
        {
            "mode": "latitudes",
            "time": "0001-01-01T05:00:00Z",
            "longitude": 170,
            "local_noon": True,
            "shadow_ratio": 1,
        }
    )
    add(
        {
            "mode": "latitudes",
            "time": "9999-12-31T20:00:00Z",
            "longitude": 170,
            "local_noon": True,
            "shadow_ratio": 1,
        }
    )
    add(
        {
            "mode": "latitudes",
            "time": "9999-12-31T20:00:00Z",
            "longitude": -170,
            "local_noon": True,
            "shadow_ratio": 1,
        }
    )
    add(
        {
            "mode": "times",
            "latitude": 1,
            "longitude": 1,
            "time_from": "9999-12-31T23:00:00-05:00",
            "time_to": "9999-12-31T23:30:00-05:00",
            "shadow_ratio": 1,
        }
    )
    for config in CONFIGS:
        if config and any(isinstance(v, float) and v != v for v in config.values()):
            continue
        add(
            {
                "mode": "times",
                "latitude": 10,
                "longitude": 10,
                "time_from": "2025-06-21T00:00:00Z",
                "time_to": "2025-06-23T12:00:00Z",
                "shadow_ratio": 0.8,
            },
            config,
        )
        add({"mode": "position", "latitude": 10, "longitude": 10, "time": "2025-06-21T09:00:00Z"}, config)

    # Random runs.
    for i in range(240 * k):
        lat, lon = (
            rng.choice(PLACES) if rng.random() < 0.3 else (rng.uniform(-90, 90), rng.uniform(-180, 180))
        )
        t = rand_time(rng, 1900, 2100)
        inp: dict[str, Any] = {}
        mode = ["position", "times", "latitudes"][i % 3]
        bearing, ratio = shadow(lat, lon, t)
        if mode == "position":
            inp = {"mode": mode, "latitude": lat, "longitude": lon, "time": iso(t)}
            if rng.random() < 0.3:
                inp["azimuth_tolerance_deg"] = rng.uniform(0.1, 90)
        elif mode == "times":
            span = timedelta(hours=rng.choice([1, 6, 24, 36, 72]) * rng.uniform(0.5, 1.5))
            start = t - span * rng.random()
            inp = {
                "mode": mode,
                "latitude": lat,
                "longitude": lon,
                "time_from": iso(start),
                "time_to": iso(start + span),
            }
            choice = rng.random()
            if choice < 0.4:
                inp["shadow_bearing_deg"] = rng.choice([round(bearing) % 360, bearing, rng.uniform(0, 359.9)])
            elif choice < 0.6:
                inp["sun_azimuth_deg"] = rng.uniform(0, 359.9)
            if rng.random() < 0.6:
                inp["shadow_ratio"] = rng.choice([round(min(ratio, 1000), 2) or 0.01, rng.uniform(0.05, 20)])
                if rng.random() < 0.5:
                    inp["ratio_tolerance"] = rng.uniform(0.01, 0.9)
            elif rng.random() < 0.6:
                inp["sun_elevation_deg"] = rng.uniform(0.5, 90)
                if rng.random() < 0.5:
                    inp["elevation_tolerance_deg"] = rng.uniform(0.1, 45)
            if rng.random() < 0.4:
                inp["azimuth_tolerance_deg"] = rng.uniform(0.1, 90)
        else:
            inp = {"mode": mode, "time": iso(t)}
            if rng.random() < 0.5:
                inp["longitude"] = lon
            if rng.random() < 0.3:
                inp["local_noon"] = True
            if rng.random() < 0.6:
                inp["shadow_ratio"] = rng.choice(
                    [round(min(ratio, 1000), 2) or 0.01, rng.uniform(0.01, 1000)]
                )
                if rng.random() < 0.5:
                    inp["ratio_tolerance"] = rng.uniform(0.01, 0.9)
            else:
                inp["sun_elevation_deg"] = rng.uniform(0.1, 90)
                if rng.random() < 0.5:
                    inp["elevation_tolerance_deg"] = rng.uniform(0.1, 45)
        add(inp, rng.choice(CONFIGS[:7]) if rng.random() < 0.3 else None)
    return cases


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    inp = SunInput.model_validate(case["input"])
    ctx = FakeContext(ADAPTER, config=case["config"])
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    except Exception as e:  # what the reference lets escape
        out["summary"] = None
        out["error"] = {"class": "InternalError", "message": crash(e)}
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["tokens"] = ctx.tokens
    return out


def build(seed: int, k: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = {"schema": SunInput.model_json_schema(), "cases": [verdict(c) for c in input_cases(rng, k)]}
    solar_data = solar_cases(rng, k)
    runs = [asyncio.run(run_one(c)) for c in run_cases(rng, k)]
    return {"inputs.json": dump(inputs), "solar.json": dump(solar_data), "runs.json": dump(runs)}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--fuzz", type=int, default=0)
    parser.add_argument("--seed", type=int, default=15)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.fuzz:
        if not args.out:
            parser.error("--fuzz needs --out")
        files = build(args.seed, args.fuzz)
        args.out.mkdir(parents=True, exist_ok=True)
        for name, text in files.items():
            (args.out / name).write_text(text)
        return 0
    files = build(15, 1)
    if args.check:
        stale = [n for n, text in files.items() if (OUT / n).read_text() != text]
        if stale:
            sys.stderr.write(
                f"stale: {', '.join(stale)}; rerun scripts/rust_parity/geo_suncalc_fixtures.py\n"
            )
            return 1
        return 0
    OUT.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (OUT / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
