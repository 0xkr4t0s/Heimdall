"""Parity fixtures for the `heimdall-solver` crate (card R12, ADR-0043), written by the Python
reference (`heimdall/geoint/solver.py`).

The Rust tests in `crates/heimdall-solver/tests/parity.rs` read what this writes and must agree with
it. Run it from `backend/` whenever the Python reference or the case list changes (it needs shapely,
so it runs in the backend's own environment):

    cd backend && uv run python ../scripts/rust_parity/solver_fixtures.py

What it writes, into `crates/heimdall-solver/tests/fixtures/`:
- `solve_cases.json`: whole solver passes. Each case holds the input (clues, candidates, feature hits,
  prior, options) and what `solve()` returned: the summary (`model_dump(mode="json")`), every score,
  the countries at each candidate, and the drawn space (polygon and vertex counts, bounds, planar
  area, a SHA-256 of its GeoJSON, and the GeoJSON itself when it has at most 3000 vertices). The cases are the golden case of
  `tests/unit/geoint_solver_golden.json`, hand-written edge cases, and seeded random investigations.
- `geometry.json`: `geodesic_circle`, `area_geometry` and `lon_lat_bbox` on their own, with the
  coordinates they return.

Every value is made up; the seed is fixed, so a rerun writes the same files.
"""

from __future__ import annotations

import hashlib
import json
import random
from dataclasses import fields
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import numpy as np
import shapely

from heimdall.geoint import solver
from heimdall.geoint.solver import Options, area_geometry, geodesic_circle, lon_lat_bbox, solve
from heimdall.geoint.types import CandidateView, ClueView, SolverFacts

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-solver" / "tests" / "fixtures"
GOLDEN = ROOT / "backend" / "tests" / "unit" / "geoint_solver_golden.json"
SEED = 20261218
RANDOM_CASES = 120
NOW = datetime(2026, 12, 18, tzinfo=UTC)


def clue(cid: str, *constraints: dict[str, Any], status: str = "accepted", confidence: float = 0.9) -> dict[str, Any]:
    return ClueView(
        id=cid,
        investigation_id="I",
        frame_sha256=None,
        type="other",
        value={},
        summary="",
        bbox=None,
        origin="operator" if status == "accepted" else "ai",
        status=status,
        confidence=confidence,
        constraints=list(constraints),
        skill=None,
        run_id=None,
        evidence_sha256=None,
        ai_meta=None,
        created_at=NOW,
        decided_at=None,
    ).model_dump(mode="json")


def cand(
    cid: str,
    lon: float | None = None,
    lat: float | None = None,
    *,
    radius: float | None = None,
    geom: dict[str, Any] | None = None,
    **extra: Any,
) -> dict[str, Any]:
    if geom is None:
        geom = {"type": "Point", "coordinates": [lon, lat]}
    base: dict[str, Any] = {
        "id": cid,
        "investigation_id": "I",
        "geom": geom,
        "radius_m": radius,
        "label": cid,
        "reasoning": "",
        "rank": None,
        "score": None,
        "score_parts": {},
        "confidence": 0.5,
        "status": "proposed",
        "eliminated_by": None,
        "supports": [],
        "contradicts": [],
        "origin": "ai",
        "run_id": None,
        "ai_meta": None,
        "entity_id": None,
        "created_at": NOW,
        "decided_at": None,
    }
    return CandidateView(**{**base, **extra}).model_dump(mode="json")


def box(west: float, south: float, east: float, north: float) -> dict[str, Any]:
    ring = [[west, south], [east, south], [east, north], [west, north], [west, south]]
    return {"type": "Polygon", "coordinates": [ring]}


def space_stats(sol: solver.Solution) -> dict[str, Any] | None:
    if sol.space is None:
        return None
    geo = sol.space_geojson()
    parts = sol.space
    bounds = [float(x) for x in shapely.total_bounds(parts)] if len(parts) else None
    vertices = int(shapely.get_num_coordinates(parts).sum()) if len(parts) else 0
    return {
        # Small spaces carry the whole GeoJSON: coordinates that went through numpy's `arcsin` can
        # differ in the last digit from libm's (numpy's own implementation, CPU-dependent), and the
        # Rust test compares those within 1e-9 degrees instead of by hash.
        "geojson": geo if vertices <= 3000 else None,
        "polygons": len(parts),
        "vertices": vertices,
        "bounds": bounds,
        "planar_area": float(shapely.area(parts).sum()) if len(parts) else 0.0,
        "geojson_sha256": hashlib.sha256(
            json.dumps(geo, sort_keys=True, separators=(",", ":")).encode()
        ).hexdigest(),
    }


def run_case(name: str, clues: list[dict[str, Any]], cands: list[dict[str, Any]], *, facts: Any = None,
             prior: dict[str, float] | None = None, options: dict[str, Any] | None = None) -> dict[str, Any]:
    solver.clear_cache()
    sol = solve(
        [ClueView.model_validate(c) for c in clues],
        [CandidateView.model_validate(c) for c in cands],
        facts=SolverFacts.model_validate(facts) if facts is not None else None,
        prior=prior,
        options=Options(**(options or {})),
    )
    return {
        "name": name,
        "input": {"clues": clues, "candidates": cands, "facts": facts, "prior": prior, "options": options or {}},
        "expect": {
            "summary": sol.summary.model_dump(mode="json"),
            "scores": [sc.model_dump(mode="json") for sc in sol.scores],
            "countries": sol.countries,
            "space": space_stats(sol),
        },
    }


# ---------- hand-written cases ----------

WARSAW, BERLIN, PARIS = (21.01, 52.23), (13.40, 52.52), (2.35, 48.86)
CHURCH = {"tags": {"amenity": "place_of_worship"}, "distance_m": 200.0}


def hand_cases() -> list[dict[str, Any]]:
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))
    g_clues = [{**clue("C00"), **c} for c in golden["clues"]]
    g_cands = [{**cand("x", 0, 0), **c} for c in golden["candidates"]]
    cases = [run_case("golden", g_clues, g_cands, facts=golden["facts"])]

    world = [cand("warsaw", *WARSAW), cand("berlin", *BERLIN), cand("paris", *PARIS),
             cand("atlantic", -30.0, 30.0), cand("suva", 178.44, -18.14), cand("taveuni", -179.95, -16.85),
             cand("southpole", 0.0, -90.0), cand("northpole", 0.0, 90.0), cand("simferopol", 34.10, 44.95),
             cand("monaco", 7.42, 43.735), cand("cayenne", -52.33, 4.93), cand("longyearbyen", 15.65, 78.22)]
    add = cases.append
    add(run_case("nothing", [], world))
    add(run_case("country-in", [clue("C01", {"kind": "country_in", "value": ["PL", "CZ"]})], world))
    add(run_case("country-not-in", [clue("C01", {"kind": "country_not_in", "value": ["PL", "DE"]})], world))
    add(run_case("country-not-in-ru", [clue("C01", {"kind": "country_not_in", "value": ["RU"]}),
                                       clue("C02", {"kind": "within", "value": box(32, 44, 37, 46.5)})], []))
    add(run_case("driving-left", [clue("C01", {"kind": "driving_side", "value": "left"})], world))
    add(run_case("driving-right-small", [clue("C01", {"kind": "driving_side", "value": "right"})], [],
                 options={"max_space_vertices": 2000}))
    add(run_case("within-fiji", [clue("C01", {"kind": "within", "value": {
        "type": "Polygon", "coordinates": [[[177, -20], [-178, -20], [-178, -15], [177, -15], [177, -20]]]}})], world))
    add(run_case("lat-band-arctic", [clue("C01", {"kind": "lat_band", "value": [75, 90]})], world))
    add(run_case("antarctica", [clue("C01", {"kind": "country_in", "value": ["AQ"]})], world))
    add(run_case("biome-1-13", [clue("C01", {"kind": "biome", "value": [1, 13]})], world))
    add(run_case("viewpoint-pole", [clue("C01", {"kind": "viewpoint", "value": {
        "point": [120.0, -89.999], "heading_deg": 0}})], world))
    add(run_case("monaco-sliver", [clue("C01", {"kind": "country_in", "value": ["MC"]}),
                                   clue("C02", {"kind": "within", "value": box(7.415, 43.73, 7.425, 43.74)})], world))
    add(run_case("three-way", [clue("C01", {"kind": "country_in", "value": ["FR", "DE"]}),
                               clue("C02", {"kind": "country_in", "value": ["DE", "PL"]}),
                               clue("C03", {"kind": "country_in", "value": ["PL", "FR"]})], world))
    add(run_case("kinds-clash", [
        clue("C01", {"kind": "country_in", "value": ["PL"]}),
        clue("C02", {"kind": "within", "value": box(0, 20, 10, 30)}, status="proposed", confidence=0.9),
        clue("C03", {"kind": "lat_band", "value": [-10, 10]}, status="proposed", confidence=0.8),
        clue("C04", {"kind": "driving_side", "value": "left"}, status="proposed", confidence=0.75)], world))
    hits = {"value": CHURCH, "searched": box(20.8, 52.1, 21.3, 52.4), "points": [[21.0122, 52.2297]]}
    second = {"value": CHURCH, "searched": box(21.3, 52.1, 21.8, 52.4), "points": []}
    near = [cand("by-the-church", 21.0130, 52.2300), cand("across-town", 21.05, 52.25), cand("berlin", *BERLIN),
            cand("east", 21.5, 52.2)]
    add(run_case("near-feature", [clue("C01", {"kind": "near_feature", "value": CHURCH})], near,
                 facts={"near_feature": [hits, second]}))
    add(run_case("near-feature-cut", [clue("C01", {"kind": "near_feature", "value": CHURCH})], near,
                 facts={"near_feature": [{**hits, "truncated": True}]}))
    lighthouse = {"tags": {"man_made": "lighthouse"}, "distance_m": 5_000.0}
    add(run_case("near-feature-antimeridian", [clue("C01", {"kind": "near_feature", "value": lighthouse})],
                 [cand("just-west", 179.95, 66.0), cand("inland", 178.5, 66.0)],
                 facts={"near_feature": [{"value": lighthouse, "searched": {
                     "type": "Polygon", "coordinates": [[[178, 65], [-178, 65], [-178, 67], [178, 67], [178, 65]]]},
                     "points": [[-179.95, 66.0]]}]}))
    sun = {"azimuth_deg": 3.0, "tolerance_deg": 5.0}
    window = {"time_from": "2024-06-21T22:45:00Z", "time_to": "2024-06-21T23:15:00Z"}
    add(run_case("sun-midnight", [clue("C01", {"kind": "sun", "value": {**sun, **window, "elevation_deg": 3.0}})],
                 world + [cand("tromso", 18.96, 69.65), cand("capetown", 18.42, -33.92)]))
    add(run_case("sun-season", [clue("C01", {"kind": "sun", "value": {
        "azimuth_deg": 180.0, "elevation_deg": 18.0, "tolerance_deg": 2.0,
        "time_from": "2023-11-01T00:00:00Z", "time_to": "2024-02-28T00:00:00Z"}})],
        [cand("paris", *PARIS), cand("capetown", 18.42, -33.92), cand("manaus", -60.02, -3.12)]))
    add(run_case("time-ranges", [
        clue("C01", {"kind": "time_range", "value": {"earliest": "2022-03-01T00:00:00Z"}}),
        clue("C02", {"kind": "time_range", "value": {"earliest": "2021-01-01T00:00:00",
                                                     "latest": "2022-06-01T00:00:00+02:00"}}),
        clue("C03", {"kind": "time_range", "value": {"earliest": "2023-01-01T00:00:00Z"}},
             status="proposed", confidence=0.9),
        clue("C04", {"kind": "sun", "value": {"azimuth_deg": 180, "time_from": "2024-07-01T00:00:00Z",
                                              "time_to": "2024-07-02T00:00:00Z"}})], world))
    add(run_case("time-empty", [
        clue("C01", {"kind": "time_range", "value": {"earliest": "2024-06-01T00:00:00Z"}}),
        clue("C02", {"kind": "time_range", "value": {"latest": "2024-01-01T00:00:00Z"}}),
        clue("C03", {"kind": "sun", "value": {"azimuth_deg": 180}}),
        clue("C04", {"kind": "sun", "value": {"azimuth_deg": 180, "time_from": "2024-07-01T00:00:00Z",
                                              "time_to": "2024-07-02T00:00:00Z"}})], world))
    add(run_case("unreadable", [clue("C01", {"kind": "country_in", "value": ["Poland"]},
                                     {"kind": "teleport", "value": 1}, {"value": 2}, {"kind": 7},
                                     {"kind": None}, {"kind": ["x", "y'"]}, {"kind": {"a": 1.5, "b": True}},
                                     {"kind": "lat_band", "value": [40, 60]})], world))
    add(run_case("scores", [
        clue("C01"), clue("C02", status="proposed", confidence=0.8), clue("C03", status="rejected"),
        clue("C04", {"kind": "country_in", "value": ["DE"]}, status="proposed", confidence=0.4)],
        [cand("warsaw", *WARSAW, confidence=0.6, supports=["C01", "C02", "C03", "C01"], contradicts=["C04"]),
         cand("berlin", *BERLIN, confidence=0.9, supports=["C02"], contradicts=["C01", "nope"]),
         cand("paris", *PARIS, confidence=0.2)], prior={"paris": 1.0}, options={"w_prior": 2.0}))
    add(run_case("ties", [], [
        cand("b", 21.0, 52.0), cand("a", 21.0, 52.0), cand("c", 21.0, 52.0),
        cand("rejected", 21.0, 52.0, status="rejected", confidence=1.0),
        cand("confirmed", 21.0, 52.0, status="confirmed", confidence=1.0),
        cand("was-out", 13.4, 52.5, status="eliminated", eliminated_by="C09#0:country_in")]))
    areas = [cand("mazovia", geom=box(19.5, 51.5, 22.5, 53.0)), cand("oder", geom=box(14.0, 52.0, 15.0, 52.6)),
             cand("two-islands", geom={"type": "MultiPolygon", "coordinates": [
                 box(-0.5, 51.3, 0.2, 51.7)["coordinates"], box(2.2, 48.8, 2.5, 48.9)["coordinates"]]}),
             cand("fiji-area", geom={"type": "Polygon", "coordinates": [
                 [[179, -18], [-179, -18], [-179, -16], [179, -16], [179, -18]]]}),
             cand("near-pole", 0.0, 89.8, radius=60_000), cand("frankfurt-oder", 14.545, 52.345)]
    for i, (kind, value) in enumerate([
        ("country_in", ["PL"]), ("country_not_in", ["PL"]), ("driving_side", "left"), ("lat_band", [52.9, 60]),
        ("not_within", box(19, 51, 23, 54)), ("within", box(170, 89.0, 180, 90.0)), ("country_in", ["FJ"]),
        ("biome", [4, 6]),
    ]):
        add(run_case(f"areas-{i}-{kind}", [clue("C01", {"kind": kind, "value": value})], areas))
    add(run_case("strict-border", [clue("C01", {"kind": "country_in", "value": ["PL"]})], areas,
                 options={"country_tolerance_m": 0.0, "biome_tolerance_m": 0.0}))
    add(run_case("lower-threshold", [clue("C01", {"kind": "country_in", "value": ["PL"]}, status="proposed",
                                          confidence=0.6)], world, options={"enforce_min_confidence": 0.5}))
    return cases


# ---------- random investigations ----------

CODES = ["PL", "DE", "CZ", "SK", "UA", "BY", "LT", "RU", "FR", "GB", "IE", "ES", "PT", "IT", "NO", "SJ", "SE",
         "FI", "US", "CA", "MX", "BR", "AR", "CL", "ZA", "AU", "NZ", "JP", "CN", "IN", "PK", "ID", "FJ", "GF", "MC",
         "AQ", "EG", "SD", "KE", "TR", "GR", "CY", "XK", "TW", "KR", "KP", "HK", "MO", "SG", "MY", "TH"]
SPOTS = [(21.01, 52.23), (13.40, 52.52), (2.35, 48.86), (-0.13, 51.51), (34.10, 44.95), (139.69, 35.69),
         (-73.98, 40.75), (151.21, -33.87), (18.42, -33.92), (-60.02, -3.12), (178.44, -18.14), (-179.95, -16.85),
         (15.65, 78.22), (18.96, 69.65), (37.62, 55.75), (30.52, 50.45), (-3.70, 40.42), (77.21, 28.61),
         (114.17, 22.30), (-169.80, 66.16), (7.42, 43.735), (-52.33, 4.93), (31.24, 30.04), (0.0, -89.5)]


def rnd_point(rng: random.Random, spread: float) -> tuple[float, float]:
    if rng.random() < 0.25:
        return round(rng.uniform(-180, 180), 4), round(rng.uniform(-85, 85), 4)
    lon, lat = rng.choice(SPOTS)
    lon = lon + rng.uniform(-spread, spread)
    lon = (lon + 180.0) % 360.0 - 180.0
    lat = max(-90.0, min(90.0, lat + rng.uniform(-spread, spread)))
    return round(lon, 4), round(lat, 4)


def rnd_box(rng: random.Random) -> dict[str, Any]:
    lon, lat = rnd_point(rng, 3.0)
    w, h = rng.choice([0.2, 1.0, 4.0, 12.0]), rng.choice([0.2, 1.0, 4.0, 10.0])
    south, north = max(-90.0, lat - h / 2), min(90.0, lat + h / 2)
    west, east = lon - w / 2, lon + w / 2
    if west < -180:
        west += 360  # drawn across the antimeridian, the short way round
    if east > 180:
        east -= 360
    poly = box(round(west, 4), round(south, 4), round(east, 4), round(north, 4))
    if rng.random() < 0.15:
        other = rnd_box_plain(rng)
        return {"type": "MultiPolygon", "coordinates": [poly["coordinates"], other["coordinates"]]}
    return poly


def rnd_box_plain(rng: random.Random) -> dict[str, Any]:
    lon, lat = rnd_point(rng, 3.0)
    lon = max(-179.0, min(178.0, lon))
    lat = max(-89.0, min(88.0, lat))
    return box(lon, lat, round(lon + 1.0, 4), round(lat + 1.0, 4))


FEATURES = [CHURCH, {"tags": {"railway": "station"}, "distance_m": 1500.0},
            {"tags": {"man_made": "lighthouse"}, "distance_m": 5000.0}]


def rnd_constraint(rng: random.Random) -> dict[str, Any]:
    kind = rng.choice(["country_in", "country_in", "country_not_in", "driving_side", "within", "not_within",
                       "lat_band", "biome", "near_feature", "sun", "time_range", "viewpoint", "bad"])
    if kind in ("country_in", "country_not_in"):
        return {"kind": kind, "value": rng.sample(CODES, rng.randint(1, 6))}
    if kind == "driving_side":
        return {"kind": kind, "value": rng.choice(["left", "right"])}
    if kind in ("within", "not_within"):
        return {"kind": kind, "value": rnd_box(rng)}
    if kind == "lat_band":
        lo = rng.choice([-90, -60, -35, 0, 20, 35, 45, 50, 60, 75])
        return {"kind": kind, "value": [lo, min(90, lo + rng.choice([5, 10, 25, 40]))]}
    if kind == "biome":
        return {"kind": kind, "value": rng.sample(range(1, 15), rng.randint(1, 4))}
    if kind == "near_feature":
        return {"kind": kind, "value": rng.choice(FEATURES)}
    if kind == "sun":
        value: dict[str, Any] = {"azimuth_deg": rng.choice([0, 90, 135, 180, 200, 270, 359.5]),
                                 "tolerance_deg": rng.choice([2, 10, 30])}
        if rng.random() < 0.5:
            value["elevation_deg"] = rng.choice([5, 20, 45, 60])
        if rng.random() < 0.75:
            day = rng.randint(1, 28)
            month = rng.randint(1, 12)
            hours = rng.choice([1, 6, 30, 24 * 10])
            start = datetime(2024, month, day, rng.randint(0, 23), tzinfo=UTC)
            value["time_from"] = start.isoformat()
            value["time_to"] = datetime.fromtimestamp(start.timestamp() + hours * 3600, tz=UTC).isoformat()
        return {"kind": kind, "value": value}
    if kind == "time_range":
        y = rng.choice([2023, 2024])
        lo = f"{y}-0{rng.randint(1, 9)}-01T00:00:00Z"
        hi = f"{y}-{rng.randint(10, 12)}-01T00:00:00Z"
        pick = rng.random()
        return {"kind": kind, "value": {"earliest": lo} if pick < 0.3 else {"latest": hi} if pick < 0.5
                else {"earliest": lo, "latest": hi}}
    if kind == "viewpoint":
        lon, lat = rnd_point(rng, 0.01)
        return {"kind": kind, "value": {"point": [lon, lat], "heading_deg": rng.randint(0, 359)}}
    return rng.choice([{"kind": "lat_band", "value": [10, 5]}, {"kind": "teleport"}, {"value": ["PL"]}])


def rnd_case(rng: random.Random, n: int) -> dict[str, Any]:
    clues = []
    for i in range(rng.randint(1, 6)):
        status = rng.choice(["accepted", "proposed", "proposed", "rejected"])
        confidence = rng.choice([0.3, 0.5, 0.65, 0.7, 0.75, 0.8, 0.9, 1.0])
        cons = [rnd_constraint(rng) for _ in range(rng.choice([1, 1, 1, 2]))]
        clues.append(clue(f"C{i:02d}", *cons, status=status, confidence=confidence))
    clue_ids = [c["id"] for c in clues] + ["ghost"]
    cands = []
    for j in range(rng.randint(0, 12)):
        status = rng.choice(["proposed"] * 6 + ["rejected", "confirmed", "eliminated"])
        extra: dict[str, Any] = {
            "confidence": round(rng.random(), 2),
            "status": status,
            "supports": rng.sample(clue_ids, rng.randint(0, 2)),
            "contradicts": rng.sample(clue_ids, rng.randint(0, 1)),
        }
        if rng.random() < 0.2:
            cands.append(cand(f"K{j:02d}", geom=rnd_box(rng), **extra))
        else:
            lon, lat = rnd_point(rng, 2.0)
            cands.append(cand(f"K{j:02d}", lon, lat, radius=rng.choice([None, None, 500.0, 25_000.0, 150_000.0]),
                              **extra))
    facts = None
    wanted = [c["value"] for cl in clues for c in cl["constraints"] if c.get("kind") == "near_feature"]
    if wanted and rng.random() < 0.8:
        hits = []
        for value in wanted:
            for _ in range(rng.randint(1, 2)):
                searched = rnd_box(rng)
                pts = []
                for _ in range(rng.randint(0, 6)):
                    if cands and rng.random() < 0.5:
                        c = rng.choice(cands)
                        if c["geom"]["type"] == "Point":
                            x, y = c["geom"]["coordinates"]
                            pts.append([round(x + rng.uniform(-0.01, 0.01), 5), round(y + rng.uniform(-0.01, 0.01), 5)])
                            continue
                    pts.append(list(rnd_point(rng, 1.0)))
                hits.append({"value": value, "searched": searched, "points": pts, "truncated": rng.random() < 0.15})
        facts = {"near_feature": hits}
    prior = {c["id"]: round(rng.random(), 2) for c in cands} if rng.random() < 0.3 else None
    options: dict[str, Any] = {}
    if rng.random() < 0.2:
        options = {"w_prior": 1.5, "enforce_min_confidence": 0.6, "proposed_weight": 0.4}
    return run_case(f"random-{n:03d}", clues, cands, facts=facts, prior=prior, options=options)


# ---------- geometry ----------


def coords(geom: Any) -> Any:
    return json.loads(shapely.to_geojson(geom))


def geometry_cases() -> dict[str, Any]:
    circles = []
    for lon, lat, r in [(21.0, 52.0, 10_000.0), (179.9, 0.0, 50_000.0), (40.0, 89.5, 100_000.0),
                        (0.0, -90.0, 500_000.0), (-179.95, 66.0, 5_000.0), (120.0, -89.999, 1_000.0),
                        (0.0, 0.0, 1.0), (10.0, 45.0, 3_000_000.0), (-170.0, -60.0, 2_000_000.0),
                        (0.0, 89.8, 60_000.0), (-73.98, 40.75, 200.0)]:
        circles.append({"lon": lon, "lat": lat, "radius_m": r, "geometry": coords(geodesic_circle(lon, lat, r))})
    areas = []
    for g in [box(19.5, 51.5, 22.5, 53.0),
              {"type": "Polygon", "coordinates": [[[177, -20], [-178, -20], [-178, -15], [177, -15], [177, -20]]]},
              {"type": "Polygon", "coordinates": [[[0, 0], [2, 2], [2, 0], [0, 2], [0, 0]]]},  # a bow tie
              {"type": "MultiPolygon", "coordinates": [box(-0.5, 51.3, 0.2, 51.7)["coordinates"],
                                                       box(0.0, 51.5, 1.0, 52.0)["coordinates"]]},
              {"type": "Polygon", "coordinates": [[[170, 10], [-170, 10], [-170, 20], [170, 20], [170, 10]],
                                                  [[175, 12], [178, 12], [178, 14], [175, 14], [175, 12]]]},
              {"type": "Polygon", "coordinates": [[[-10, 0], [10, 0], [10, 5], [-10, 5], [-10, 0]]]}]:
        areas.append({"input": g, "geometry": coords(area_geometry(g))})
    bboxes = []
    for parts in [[(-125, 25, -66, 49), (129, 31, 146, 45)], [(10, 0, 20, 5), (30, 1, 40, 6)], [],
                  [(-180, -10, -170, 10), (170, -5, 180, 5)], [(-180, 0, 180, 1)],
                  [(0.123456789, 1.000004, 0.2, 1.5), (-100.5, -3, -99.0000049, 2)]]:
        arr = np.array([shapely.box(*p) for p in parts], dtype=object)
        bboxes.append({"boxes": parts, "bbox": lon_lat_bbox(arr)})
    return {"circles": circles, "areas": areas, "bboxes": bboxes}


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    rng = random.Random(SEED)
    cases = hand_cases() + [rnd_case(rng, n) for n in range(RANDOM_CASES)]
    defaults = {f.name: getattr(Options(), f.name) for f in fields(Options)}
    head = {"about": __doc__.splitlines()[0], "defaults": defaults}
    # One case per line keeps the file small and its diffs readable.
    lines = [json.dumps(c, sort_keys=True, separators=(",", ":")) for c in cases]
    text = json.dumps(head, sort_keys=True)[:-1] + ', "cases": [\n' + ",\n".join(lines) + "\n]}\n"
    (OUT / "solve_cases.json").write_text(text, encoding="utf-8")
    (OUT / "geometry.json").write_text(json.dumps(geometry_cases(), indent=1, sort_keys=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
