"""The constraint solver (13 §4.1, GEO-012, MG.6): golden cases for every constraint kind alone and
combined, the antimeridian and the poles, conflicts, weights, the score breakdown, determinism and
speed. Runs offline on the bundled layers."""

from __future__ import annotations

import hashlib
import json
import random
import re
import time
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import numpy as np
import pytest
import shapely

from heimdall.core.solar import sun_position
from heimdall.geoint import solver
from heimdall.geoint.solver import Options, geodesic_circle, lon_lat_bbox, solve
from heimdall.geoint.types import CONSTRAINT_KINDS, CandidateView, ClueView, SolverFacts
from heimdall.geoint.vocab import ISO_ALPHA2

NOW = datetime(2026, 12, 18, tzinfo=UTC)
GOLDEN = Path(__file__).with_name("geoint_solver_golden.json")

# lon, lat
PLACES: dict[str, tuple[float, float]] = {
    "warsaw": (21.01, 52.23),
    "berlin": (13.40, 52.52),
    "london": (-0.13, 51.51),
    "paris": (2.35, 48.86),
    "hongkong": (114.17, 22.30),
    "shenzhen": (114.06, 22.62),
    "atlantic": (-30.0, 30.0),
    "sahara": (5.0, 25.0),
    "manaus": (-60.02, -3.12),
    "suva": (178.44, -18.14),
    "taveuni": (-179.95, -16.85),
    "uelen": (-169.80, 66.16),
    "southpole": (0.0, -90.0),
    "northpole": (0.0, 90.0),
    "longyearbyen": (15.65, 78.22),
    "tromso": (18.96, 69.65),
    "capetown": (18.42, -33.92),
    "simferopol": (34.10, 44.95),
    "cayenne": (-52.33, 4.93),
    "monaco": (7.42, 43.735),
    "tokyo": (139.69, 35.69),
}


def clue(n: int, *constraints: dict[str, Any], status: str = "accepted", confidence: float = 0.9) -> ClueView:
    return ClueView(
        id=f"C{n:02d}",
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
    )


def cand(
    name: str,
    lon: float | None = None,
    lat: float | None = None,
    *,
    radius: float | None = None,
    geom: dict[str, Any] | None = None,
    **fields: Any,
) -> CandidateView:
    if geom is None:
        if lon is None or lat is None:
            lon, lat = PLACES[name]
        geom = {"type": "Point", "coordinates": [lon, lat]}
    base: dict[str, Any] = {
        "id": name,
        "investigation_id": "I",
        "geom": geom,
        "radius_m": radius,
        "label": name,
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
    return CandidateView(**{**base, **fields})


def places(*names: str) -> list[CandidateView]:
    return [cand(n) for n in (names or PLACES)]


def kept(sol: solver.Solution) -> set[str]:
    return {sc.id for sc in sol.scores if sc.eliminated_by is None}


def gone(sol: solver.Solution) -> dict[str, str]:
    return {sc.id: sc.eliminated_by for sc in sol.scores if sc.eliminated_by is not None}


def roles(sol: solver.Solution) -> dict[str, str]:
    return {c.ref: c.role for c in sol.summary.constraints}


def box(west: float, south: float, east: float, north: float) -> dict[str, Any]:
    ring = [[west, south], [east, south], [east, north], [west, north], [west, south]]
    return {"type": "Polygon", "coordinates": [ring]}


# ---------- the bundled layers ----------


def test_layers_match_their_recorded_hashes_and_cover_every_iso_code() -> None:
    lay = solver.layers()
    manifest = lay.manifest
    for name in ("countries", "countries_coarse", "biomes", "biomes_coarse"):
        raw = (solver.DATA_DIR / manifest[name]["file"]).read_bytes()
        assert hashlib.sha256(raw).hexdigest() == manifest[name]["sha256"], name
    assert set().union(*lay.codes) == set(ISO_ALPHA2)
    assert lay.left < set(ISO_ALPHA2) and {"GB", "JP", "AU", "IN", "ZA"} <= lay.left
    assert not lay.left & {"US", "FR", "CN", "RU", "BR"}
    assert set(np.unique(lay.fine.biome_of).tolist()) == set(range(1, 15))
    assert set(np.unique(lay.coarse.biome_of).tolist()) == set(range(1, 15))
    for source in manifest["sources"].values():
        assert source["licence"] in ("Public domain", "CC BY 4.0") and len(source["sha256"]) == 64
    total = sum(manifest[n]["bytes"] for n in ("countries", "countries_coarse", "biomes", "biomes_coarse"))
    assert total < 30_000_000  # the bundle stays well under the 30 MB the plan allows


def test_a_changed_layer_is_refused(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for f in solver.DATA_DIR.iterdir():
        (tmp_path / f.name).write_bytes(f.read_bytes())
    (tmp_path / "biomes_coarse.wkb.gz").write_bytes(b"not the layer")
    monkeypatch.setattr(solver, "DATA_DIR", tmp_path)
    solver.layers.cache_clear()
    try:
        with pytest.raises(solver.SolverDataError, match="biomes_coarse"):
            solver.layers()
    finally:
        monkeypatch.undo()
        solver.layers.cache_clear()


def test_every_kind_of_13_5_4_is_handled() -> None:
    examples: dict[str, Any] = {
        "country_in": ["PL"],
        "country_not_in": ["PL"],
        "within": box(20, 52, 22, 53),
        "not_within": box(20, 52, 22, 53),
        "lat_band": [50, 55],
        "biome": [4],
        "near_feature": {"tags": {"amenity": "place_of_worship"}},
        "sun": {"azimuth_deg": 180, "time_from": "2024-06-20T10:00:00Z", "time_to": "2024-06-20T14:00:00Z"},
        "driving_side": "right",
        "time_range": {"earliest": "2024-06-01T00:00:00Z"},
        "viewpoint": {"point": [21.01, 52.23], "heading_deg": 90},
    }
    assert set(examples) == set(CONSTRAINT_KINDS)
    for n, (kind, value) in enumerate(examples.items()):
        sol = solve([clue(n, {"kind": kind, "value": value})], places("warsaw"))
        [c] = sol.summary.constraints
        assert c.kind == kind and c.role in ("enforced", "unresolved"), kind
        assert c.role == "unresolved" if kind == "near_feature" else c.role == "enforced", kind


# ---------- each kind alone ----------


def test_no_constraints_ranks_everything_and_leaves_the_world_open() -> None:
    sol = solve([], places("warsaw", "berlin"))
    assert sol.space is None and sol.space_geojson() is None
    assert sol.summary.space.constrained is False and sol.summary.space.empty is False
    assert kept(sol) == {"warsaw", "berlin"}
    assert sol.summary.text == "ranked 2 candidates; none eliminated"
    assert sol.countries == {"berlin": ["DE"], "warsaw": ["PL"]}


def test_country_in() -> None:
    sol = solve([clue(1, {"kind": "country_in", "value": ["PL", "CZ"]})], places())
    assert kept(sol) == {"warsaw"}
    assert gone(sol)["berlin"] == "C01#0:country_in"
    assert gone(sol)["atlantic"] == "C01#0:country_in"  # the open sea is in no country
    assert sol.summary.space.countries == ["CZ", "PL"]
    assert sol.summary.space.area_km2 == pytest.approx(312_000 + 78_900, rel=0.03)
    west, south, east, north = sol.summary.space.bbox or []
    assert (west, south, east, north) == pytest.approx((12.09, 48.55, 24.15, 54.84), abs=0.1)


def test_country_not_in() -> None:
    sol = solve([clue(1, {"kind": "country_not_in", "value": ["PL", "DE"]})], places())
    assert gone(sol) == {"warsaw": "C01#0:country_not_in", "berlin": "C01#0:country_not_in"}
    assert "atlantic" in kept(sol) and "northpole" in kept(sol)  # excluding countries leaves the seas
    assert sol.summary.space.country_count == len(ISO_ALPHA2) - 2 and sol.summary.space.countries is None


def test_driving_side() -> None:
    left = solve([clue(1, {"kind": "driving_side", "value": "left"})], places())
    assert kept(left) == {"london", "hongkong", "suva", "taveuni", "capetown", "tokyo"}
    assert gone(left)["shenzhen"] == "C01#0:driving_side"
    right = solve([clue(1, {"kind": "driving_side", "value": "right"})], places())
    assert set(gone(right)) == kept(left)
    assert "atlantic" in kept(right)


def test_within_and_not_within() -> None:
    mazovia = box(19.5, 51.5, 22.5, 53.0)
    inside = solve([clue(1, {"kind": "within", "value": mazovia})], places())
    assert kept(inside) == {"warsaw"}
    assert gone(inside)["berlin"] == "C01#0:within"
    assert inside.summary.space.bbox == [19.5, 51.5, 22.5, 53.0]
    assert inside.summary.space.countries == ["PL"]
    outside = solve([clue(1, {"kind": "not_within", "value": mazovia})], places())
    assert gone(outside) == {"warsaw": "C01#0:not_within"}
    # A candidate whose radius reaches into the area stays for `within`, and one whose radius
    # reaches out of it stays for `not_within`.
    near = [cand("edge", 19.4, 52.0, radius=20_000), cand("far", 19.0, 52.0, radius=20_000)]
    assert kept(solve([clue(1, {"kind": "within", "value": mazovia})], near)) == {"edge"}
    wide = [cand("wide", 21.0, 52.2, radius=150_000), cand("tight", 21.0, 52.2, radius=1_000)]
    assert kept(solve([clue(1, {"kind": "not_within", "value": mazovia})], wide)) == {"wide"}


def test_lat_band() -> None:
    sol = solve([clue(1, {"kind": "lat_band", "value": [45, 55]})], places())
    assert kept(sol) == {"warsaw", "berlin", "london", "paris"}
    assert gone(sol)["simferopol"] == "C01#0:lat_band"  # 44.95 N
    assert sol.summary.space.bbox == pytest.approx([-180, 45, 180, 55], abs=1e-4)
    assert kept(
        solve([clue(1, {"kind": "lat_band", "value": [45, 55]})], [cand("s", 34.1, 44.95, radius=10_000)])
    )


def test_biome() -> None:
    desert = solve([clue(1, {"kind": "biome", "value": [13]})], places())
    assert kept(desert) == {"sahara"}
    assert gone(desert)["manaus"] == "C01#0:biome"
    rainforest = solve([clue(1, {"kind": "biome", "value": [1]})], places())
    assert {"manaus", "cayenne", "suva", "hongkong"} <= kept(rainforest)
    assert not {"sahara", "warsaw", "tromso", "atlantic"} & kept(rainforest)
    both = solve([clue(1, {"kind": "biome", "value": [1, 13]})], places())
    assert kept(both) == kept(desert) | kept(rainforest)


CHURCH = {"tags": {"amenity": "place_of_worship"}, "distance_m": 200.0}
SEARCHED = box(20.8, 52.1, 21.3, 52.4)


def test_near_feature_waits_for_hits_then_uses_them() -> None:
    cands = [
        cand("by-the-church", 21.0130, 52.2300),  # about 60 m from the hit
        cand("across-town", 21.05, 52.25),
        cand("berlin"),  # outside the searched area: nothing is known there
    ]
    c = clue(1, {"kind": "near_feature", "value": CHURCH})
    waiting = solve([c], cands)
    assert roles(waiting) == {"C01#0": "unresolved"} and kept(waiting) == {c.id for c in cands}
    assert waiting.summary.space.constrained is False

    hits = {"value": CHURCH, "searched": SEARCHED, "points": [[21.0122, 52.2297]]}
    found = solve([c], cands, facts=SolverFacts.model_validate({"near_feature": [hits]}))
    assert roles(found) == {"C01#0": "enforced"}
    assert gone(found) == {"across-town": "C01#0:near_feature"}
    # The space: 200 m around the hit, plus everything outside the searched area.
    drawn = shapely.MultiPolygon(list(found.space))  # type: ignore[arg-type]
    assert drawn.contains(shapely.Point(21.0125, 52.2298)) and drawn.contains(shapely.Point(13.4, 52.5))
    assert not drawn.contains(shapely.Point(21.05, 52.25))

    # Two searches of the same feature add up; a search cut short rules nothing out.
    second = {"value": CHURCH, "searched": box(21.3, 52.1, 21.8, 52.4), "points": []}
    both = solve(
        [c],
        [*cands, cand("east", 21.5, 52.2)],
        facts=SolverFacts.model_validate({"near_feature": [hits, second]}),
    )
    assert set(gone(both)) == {"across-town", "east"}
    cut = solve([c], cands, facts=SolverFacts.model_validate({"near_feature": [{**hits, "truncated": True}]}))
    assert roles(cut) == {"C01#0": "unresolved"} and not gone(cut)
    # Hits for another feature don't answer this one.
    other = {**hits, "value": {"tags": {"railway": "station"}}}
    assert roles(solve([c], cands, facts=SolverFacts.model_validate({"near_feature": [other]}))) == {
        "C01#0": "unresolved"
    }


def test_viewpoint() -> None:
    v = {"kind": "viewpoint", "value": {"point": [21.01, 52.23], "heading_deg": 90, "fov_deg": 60}}
    sol = solve([clue(1, v)], [*places("warsaw", "berlin"), cand("praga", 21.04, 52.25)])
    assert kept(sol) == {"warsaw"}  # praga is 3 km away, beyond the 1 km a viewpoint allows
    assert gone(sol)["praga"] == "C01#0:viewpoint"
    assert sol.summary.space.area_km2 == pytest.approx(3.14, rel=0.05)


def test_sun_needs_a_time_window() -> None:
    # 2024-06-21 23:00 UTC: the midnight sun stands due north over Tromso (azimuth 3, elevation 3).
    az, el = sun_position(69.65, 18.96, datetime(2024, 6, 21, 23, 0, tzinfo=UTC))
    assert (az, el) == pytest.approx((3.2, 3.1), abs=0.2)
    sun = {"azimuth_deg": 3.0, "tolerance_deg": 5.0}
    no_window = solve([clue(1, {"kind": "sun", "value": sun})], places())
    assert roles(no_window) == {"C01#0": "unresolved"} and not gone(no_window)

    window = {"time_from": "2024-06-21T22:45:00Z", "time_to": "2024-06-21T23:15:00Z"}
    north = solve([clue(1, {"kind": "sun", "value": {**sun, **window}})], places())
    assert kept(north) == {"tromso", "longyearbyen"}  # where the sun is up and in the north
    assert gone(north)["capetown"] == "C01#0:sun"
    low = solve([clue(1, {"kind": "sun", "value": {**sun, **window, "elevation_deg": 3.0}})], places())
    assert kept(low) == {"tromso"}  # at Longyearbyen it stands 12 degrees up

    # The window can come from a time_range clue instead.
    ranged = solve(
        [
            clue(1, {"kind": "sun", "value": sun}),
            clue(
                2,
                {
                    "kind": "time_range",
                    "value": {"earliest": window["time_from"], "latest": window["time_to"]},
                },
            ),
        ],
        places(),
    )
    assert roles(ranged) == {"C01#0": "enforced", "C02#0": "enforced"}
    assert kept(ranged) == kept(north)
    assert sol_time(ranged) == ("2024-06-21T22:45:00+00:00", "2024-06-21T23:15:00+00:00")


def sol_time(sol: solver.Solution) -> tuple[str | None, str | None]:
    t = sol.summary.time
    assert t is not None
    return (t.earliest.isoformat() if t.earliest else None, t.latest.isoformat() if t.latest else None)


def test_sun_between_samples_and_over_a_long_window() -> None:
    # A narrow tolerance that no 5-minute sample hits exactly still matches: samples straddle it.
    when = datetime(2024, 3, 20, 12, 2, 30, tzinfo=UTC)
    az, el = sun_position(48.86, 2.35, when)
    sun = {"azimuth_deg": round(az, 2), "elevation_deg": round(el, 2), "tolerance_deg": 0.05}
    day = {"time_from": "2024-03-20T00:00:00Z", "time_to": "2024-03-21T00:00:00Z"}
    sol = solve([clue(1, {"kind": "sun", "value": {**sun, **day}})], places("paris", "warsaw", "tokyo"))
    assert kept(sol) == {"paris"}
    # Over a season the same low noon sun fits Paris in winter but never Cape Town or Manaus.
    winter = {"azimuth_deg": 180.0, "elevation_deg": 18.0, "tolerance_deg": 2.0}
    season = {"time_from": "2023-11-01T00:00:00Z", "time_to": "2024-02-28T00:00:00Z"}
    sol = solve(
        [clue(1, {"kind": "sun", "value": {**winter, **season}})], places("paris", "capetown", "manaus")
    )
    assert kept(sol) == {"paris"}


def test_time_range_narrows_time_not_place() -> None:
    a = clue(1, {"kind": "time_range", "value": {"earliest": "2022-03-01T00:00:00Z"}})
    b = clue(
        2,
        {
            "kind": "time_range",
            "value": {"earliest": "2021-01-01T00:00:00", "latest": "2022-06-01T00:00:00+02:00"},
        },
    )
    sol = solve([a, b], places())
    assert kept(sol) == set(PLACES) and sol.summary.space.constrained is False
    assert sol_time(sol) == ("2022-03-01T00:00:00+00:00", "2022-05-31T22:00:00+00:00")
    # Ranges that leave no time are a conflict; the proposed one steps aside.
    late = clue(
        3,
        {"kind": "time_range", "value": {"earliest": "2023-01-01T00:00:00Z"}},
        status="proposed",
        confidence=0.9,
    )
    sol = solve([a, b, late], places("warsaw"))
    assert roles(sol)["C03#0"] == "set_aside"
    [conflict] = sol.summary.conflicts
    assert (conflict.a, conflict.b, conflict.what) == ("C02#0", "C03#0", "time")
    assert sol_time(sol) == ("2022-03-01T00:00:00+00:00", "2022-05-31T22:00:00+00:00")
    # Two accepted ones leave no time at all, and say so.
    late_accepted = clue(3, {"kind": "time_range", "value": {"earliest": "2023-01-01T00:00:00Z"}})
    sol = solve([a, b, late_accepted], places("warsaw"))
    assert sol.summary.time is not None and sol.summary.time.empty is True
    assert kept(sol) == {"warsaw"}


def test_a_sun_window_that_ends_before_it_starts_is_invalid_not_a_crash() -> None:
    backwards = {
        "kind": "sun",
        "value": {"azimuth_deg": 180, "time_from": "2024-07-02T00:00:00Z", "time_to": "2024-07-01T00:00:00"},
    }
    early = clue(1, {"kind": "time_range", "value": {"earliest": "2024-06-01T00:00:00Z"}})
    late = clue(2, {"kind": "time_range", "value": {"latest": "2024-01-01T00:00:00Z"}})
    sol = solve([early, late, clue(3, backwards)], places("warsaw"))
    assert roles(sol)["C03#0"] == "invalid"
    assert sol.summary.time is not None and sol.summary.time.empty is True
    # With no time left, a sun constraint that has its own window still tests candidates.
    noon = {
        "kind": "sun",
        "value": {"azimuth_deg": 180, "time_from": "2024-07-01T00:00:00Z", "time_to": "2024-07-02T00:00:00Z"},
    }
    sol = solve([early, late, clue(3, noon)], places("warsaw"))
    assert roles(sol)["C03#0"] == "enforced" and kept(sol) == {"warsaw"}


# ---------- combined ----------


def test_golden_combined_case() -> None:
    """A whole investigation, pinned: roles, conflicts, the space, each elimination and the ranking
    with its score parts. A change to the solver that moves any of it updates the file on purpose."""
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))
    assert golden["version"] == 1
    assert golden["options"] == {k: getattr(Options(), k) for k in golden["options"]}, (
        "the golden case pins the defaults"
    )
    clues = [ClueView.model_validate({**clue(0).model_dump(), **c}) for c in golden["clues"]]
    cands = [
        CandidateView.model_validate({**cand("x", 0, 0).model_dump(), **c}) for c in golden["candidates"]
    ]
    sol = solve(clues, cands, facts=SolverFacts.model_validate(golden["facts"]))
    want = golden["expect"]
    assert roles(sol) == want["roles"]
    assert [c.model_dump() for c in sol.summary.conflicts] == want["conflicts"]
    assert gone(sol) == want["eliminated"]
    assert [r.id for r in sol.summary.ranked] == want["ranking"]
    assert {sc.id: sc.score_parts for sc in sol.scores if sc.rank is not None} == want["score_parts"]
    assert {sc.id: sc.score for sc in sol.scores} == want["scores"]
    assert sol.summary.space.model_dump() == want["space"]
    assert sol.summary.text == want["text"]
    assert sol_time(sol) == tuple(want["time"])
    # Every kind of 13 §5.4 takes part.
    assert {c.kind for c in sol.summary.constraints} == set(CONSTRAINT_KINDS)


# ---------- the antimeridian and the poles ----------


def test_within_across_the_antimeridian() -> None:
    fiji = {
        "type": "Polygon",
        "coordinates": [[[177, -20], [-178, -20], [-178, -15], [177, -15], [177, -20]]],
    }
    sol = solve([clue(1, {"kind": "within", "value": fiji})], places())
    assert kept(sol) == {"suva", "taveuni"}  # one on each side of the line
    assert sol.summary.space.bbox == [177.0, -20.0, -178.0, -15.0]  # west > east: it crosses the line
    assert sol.summary.space.area_km2 == pytest.approx(294_700, rel=0.01)  # 5 degrees wide, not 355
    geo = sol.space_geojson()
    assert geo is not None and len(geo["coordinates"]) == 2
    assert all(-180 <= x <= 180 for poly in geo["coordinates"] for ring in poly for x, _ in ring)
    out = solve([clue(1, {"kind": "not_within", "value": fiji})], places())
    assert set(gone(out)) == {"suva", "taveuni"}


def test_candidates_and_features_across_the_antimeridian() -> None:
    # A candidate's radius reaches over the line.
    east_side = box(-180, -17.5, -179.0, -16.0)
    near = [cand("west-of-line", 179.9, -16.8, radius=30_000), cand("too-far", 179.0, -16.8, radius=30_000)]
    assert kept(solve([clue(1, {"kind": "within", "value": east_side})], near)) == {"west-of-line"}
    # A feature hit 4 km away on the other side of the line still counts.
    value = {"tags": {"man_made": "lighthouse"}, "distance_m": 5_000.0}
    facts = SolverFacts.model_validate(
        {
            "near_feature": [
                {
                    "value": value,
                    "searched": {
                        "type": "Polygon",
                        "coordinates": [[[178, 65], [-178, 65], [-178, 67], [178, 67], [178, 65]]],
                    },
                    "points": [[-179.95, 66.0]],
                }
            ]
        }
    )
    cands = [cand("just-west", 179.95, 66.0), cand("inland", 178.5, 66.0)]
    sol = solve([clue(1, {"kind": "near_feature", "value": value})], cands, facts=facts)
    assert gone(sol) == {"inland": "C01#0:near_feature"}
    # Countries that straddle the line.
    assert kept(solve([clue(1, {"kind": "country_in", "value": ["FJ"]})], places())) == {"suva", "taveuni"}
    assert "uelen" in kept(solve([clue(1, {"kind": "country_in", "value": ["RU"]})], places()))
    # An area candidate drawn across the line.
    area = cand(
        "area",
        geom={
            "type": "Polygon",
            "coordinates": [[[179, -18], [-179, -18], [-179, -16], [179, -16], [179, -18]]],
        },
    )
    assert kept(solve([clue(1, {"kind": "country_in", "value": ["FJ"]})], [area])) == {"area"}
    assert not kept(solve([clue(1, {"kind": "lat_band", "value": [0, 10]})], [area]))


def test_bbox_takes_the_short_way_round() -> None:
    usa_and_japan = np.array([shapely.box(-125, 25, -66, 49), shapely.box(129, 31, 146, 45)], dtype=object)
    assert lon_lat_bbox(usa_and_japan) == [129.0, 25.0, -66.0, 49.0]
    assert lon_lat_bbox(np.array([shapely.box(10, 0, 20, 5), shapely.box(30, 1, 40, 6)], dtype=object)) == [
        10.0,
        0.0,
        40.0,
        6.0,
    ]
    assert lon_lat_bbox(np.empty(0, dtype=object)) is None


def test_circles_at_the_antimeridian_and_the_poles() -> None:
    km = 1000.0
    over_line = geodesic_circle(179.9, 0.0, 50 * km)
    assert over_line.geom_type == "MultiPolygon" and len(shapely.get_parts(over_line)) == 2
    assert over_line.bounds[0] == -180.0 and over_line.bounds[2] == 180.0
    assert over_line.contains(shapely.Point(-179.8, 0.0)) and over_line.contains(shapely.Point(179.7, 0.0))
    cap = geodesic_circle(40.0, 89.5, 100 * km)  # holds the pole
    assert cap.is_valid and cap.bounds == pytest.approx((-180, 88.6, 180, 90), abs=0.05)
    assert cap.contains(shapely.Point(-140.0, 89.9)) and not cap.contains(shapely.Point(40.0, 88.0))
    south = geodesic_circle(0.0, -90.0, 500 * km)
    assert south.is_valid and south.bounds == pytest.approx((-180, -90, 180, -85.5), abs=0.05)
    # The outline is drawn just outside the true circle.
    small = geodesic_circle(21.0, 52.0, 10 * km)
    assert small.contains(shapely.Point(21.0, 52.0 + 9.99 / 111.195))
    assert not small.contains(shapely.Point(21.0, 52.0 + 10.1 / 111.195))


def test_polar_cases() -> None:
    arctic = solve([clue(1, {"kind": "lat_band", "value": [75, 90]})], places())
    assert kept(arctic) == {"longyearbyen", "northpole"}
    assert arctic.summary.space.bbox == pytest.approx([-180, 75, 180, 90], abs=1e-4)
    antarctic = solve([clue(1, {"kind": "country_in", "value": ["AQ"]})], places())
    assert kept(antarctic) == {"southpole"}
    assert (antarctic.summary.space.bbox or [0, 0])[1] == -90.0
    # Svalbard has its own code and counts as Norway too.
    for code in ("SJ", "NO"):
        assert "longyearbyen" in kept(solve([clue(1, {"kind": "country_in", "value": [code]})], places()))
    # A candidate near the pole with a radius over it meets a band on the far side of the pole.
    cands = [cand("near-pole", 0.0, 89.8, radius=60_000), cand("further", 0.0, 88.0, radius=60_000)]
    far_side = box(170, 89.0, 180, 90.0)
    assert kept(solve([clue(1, {"kind": "within", "value": far_side})], cands)) == {"near-pole"}
    # The south pole sits inside a cap drawn around it, and outside one drawn elsewhere.
    v = {"kind": "viewpoint", "value": {"point": [120.0, -89.999], "heading_deg": 0}}
    assert kept(solve([clue(1, v)], places("southpole", "capetown"))) == {"southpole"}


# ---------- units with more than one code ----------


def test_places_that_count_for_more_than_one_country() -> None:
    def only(kind: str, *codes: str) -> set[str]:
        return kept(
            solve([clue(1, {"kind": kind, "value": list(codes)})], places("simferopol", "cayenne", "monaco"))
        )

    assert "simferopol" in only("country_in", "UA") and "simferopol" in only("country_in", "RU")
    assert "simferopol" in only("country_not_in", "RU")  # still counts for UA
    assert "simferopol" not in only("country_not_in", "RU", "UA")
    assert "cayenne" in only("country_in", "GF") and "cayenne" in only("country_in", "FR")
    # The drawn space agrees: excluding RU leaves Crimea in, excluding both takes it out.
    spot = shapely.Point(34.1, 44.95)
    without_ru = solve(
        [
            clue(1, {"kind": "country_not_in", "value": ["RU"]}),
            clue(2, {"kind": "within", "value": box(32, 44, 37, 46.5)}),
        ],
        [],
    )
    assert shapely.MultiPolygon(list(without_ru.space)).contains(spot)  # type: ignore[arg-type]
    assert without_ru.summary.space.countries == ["UA"]
    without_both = solve(
        [
            clue(1, {"kind": "country_not_in", "value": ["RU", "UA"]}),
            clue(2, {"kind": "within", "value": box(32, 44, 37, 46.5)}),
        ],
        [],
    )
    assert not shapely.MultiPolygon(list(without_both.space)).contains(spot)  # type: ignore[arg-type]


def test_country_tolerance_keeps_candidates_on_the_border() -> None:
    # Slubice (PL) faces Frankfurt (Oder) across the river: 14.56 E is Germany, a few hundred metres off.
    frankfurt = [cand("frankfurt-oder", 14.545, 52.345)]
    assert kept(solve([clue(1, {"kind": "country_in", "value": ["PL"]})], frankfurt)) == {"frankfurt-oder"}
    strict = Options(country_tolerance_m=0.0)
    assert not kept(solve([clue(1, {"kind": "country_in", "value": ["PL"]})], frankfurt, options=strict))
    assert not kept(solve([clue(1, {"kind": "country_in", "value": ["PL"]})], places("berlin")))


# ---------- conflicts ----------


def test_accepted_constraints_that_leave_nowhere() -> None:
    a = clue(1, {"kind": "country_in", "value": ["PL"]})
    b = clue(2, {"kind": "country_in", "value": ["DE"]})
    sol = solve([a, b], places("warsaw", "berlin", "paris"))
    assert sol.summary.space.empty is True and sol.summary.space.constrained is True
    assert [c.model_dump() for c in sol.summary.conflicts] == [
        {"a": "C01#0", "b": "C02#0", "what": "space", "pairwise": True}
    ]
    assert roles(sol) == {"C01#0": "enforced", "C02#0": "enforced"}
    # Each candidate still names the one constraint it breaks.
    assert gone(sol) == {
        "warsaw": "C02#0:country_in",
        "berlin": "C01#0:country_in",
        "paris": "C01#0:country_in",
    }
    assert sol.space is not None and len(sol.space) == 0
    assert sol.space_geojson() == {"type": "MultiPolygon", "coordinates": []}
    assert "1 conflict between constraints" in sol.summary.text


def test_a_proposed_constraint_steps_aside_for_an_accepted_one() -> None:
    accepted = clue(2, {"kind": "country_in", "value": ["PL"]})
    proposed = clue(1, {"kind": "country_in", "value": ["DE"]}, status="proposed", confidence=0.95)
    sol = solve([proposed, accepted], places("warsaw", "berlin"))
    assert roles(sol) == {"C02#0": "enforced", "C01#0": "set_aside"}
    assert kept(sol) == {"warsaw"} and gone(sol) == {"berlin": "C02#0:country_in"}
    assert sol.summary.space.empty is False and sol.summary.space.countries == ["PL"]
    [conflict] = sol.summary.conflicts
    assert (conflict.a, conflict.b, conflict.pairwise) == ("C02#0", "C01#0", True)
    # Between two proposed ones, the more confident stands.
    weaker = clue(3, {"kind": "country_in", "value": ["PL"]}, status="proposed", confidence=0.8)
    sol = solve([proposed, weaker], places("warsaw", "berlin"))
    assert roles(sol) == {"C01#0": "enforced", "C03#0": "set_aside"} and kept(sol) == {"berlin"}


def test_a_conflict_that_takes_three() -> None:
    a = clue(1, {"kind": "country_in", "value": ["FR", "DE"]})
    b = clue(2, {"kind": "country_in", "value": ["DE", "PL"]})
    c = clue(3, {"kind": "country_in", "value": ["PL", "FR"]})
    sol = solve([a, b, c], places("warsaw", "berlin", "paris"))
    assert [x.model_dump() for x in sol.summary.conflicts] == [
        {"a": "C02#0", "b": "C03#0", "what": "space", "pairwise": False}
    ]
    assert sol.summary.space.empty is True


def test_conflicts_between_different_kinds() -> None:
    poland = clue(1, {"kind": "country_in", "value": ["PL"]})
    sahara = clue(2, {"kind": "within", "value": box(0, 20, 10, 30)}, status="proposed", confidence=0.9)
    tropics = clue(3, {"kind": "lat_band", "value": [-10, 10]}, status="proposed", confidence=0.8)
    left = clue(4, {"kind": "driving_side", "value": "left"}, status="proposed", confidence=0.75)
    sol = solve([poland, sahara, tropics, left], places("warsaw", "sahara"))
    assert roles(sol) == {
        "C01#0": "enforced",
        "C02#0": "set_aside",
        "C03#0": "set_aside",
        "C04#0": "set_aside",
    }
    assert {(c.a, c.b) for c in sol.summary.conflicts} == {
        ("C01#0", "C02#0"),
        ("C01#0", "C03#0"),
        ("C01#0", "C04#0"),
    }
    assert kept(sol) == {"warsaw"}


def test_a_sliver_the_coarse_layers_lose_is_not_a_conflict() -> None:
    # Monaco is 2 km2; the coarse outline misses most of it, the full one does not.
    harbour = box(7.415, 43.73, 7.425, 43.74)
    sol = solve(
        [clue(1, {"kind": "country_in", "value": ["MC"]}), clue(2, {"kind": "within", "value": harbour})],
        places("monaco", "paris"),
    )
    assert not sol.summary.conflicts and sol.summary.space.empty is False
    assert sol.summary.space.countries == ["MC"] and kept(sol) == {"monaco"}
    assert 0 < (sol.summary.space.area_km2 or 0) < 2


# ---------- weights, scores, ranking ----------


def test_proposed_constraints_weigh_less_than_accepted_ones() -> None:
    poland = {"kind": "country_in", "value": ["PL"]}
    cands = places("warsaw", "berlin")
    # Accepted: enforced whatever its confidence.
    assert gone(solve([clue(1, poland, confidence=0.1)], cands)) == {"berlin": "C01#0:country_in"}
    # Proposed and confident: enforced, and it comes back if the clue is rejected.
    sure = solve([clue(1, poland, status="proposed", confidence=0.7)], cands)
    assert roles(sure) == {"C01#0": "enforced"} and gone(sure) == {"berlin": "C01#0:country_in"}
    assert not gone(solve([clue(1, poland, status="rejected", confidence=0.7)], cands))
    assert solve([clue(1, poland, status="rejected")], cands).summary.constraints == []
    # Proposed and unsure: soft. Nothing is eliminated; the candidate that breaks it scores lower.
    unsure = solve([clue(1, poland, status="proposed", confidence=0.6)], cands)
    assert roles(unsure) == {"C01#0": "soft"} and not gone(unsure)
    parts = {sc.id: sc.score_parts for sc in unsure.scores}
    assert parts["berlin"]["soft_constraints"] == -0.3 and parts["warsaw"]["soft_constraints"] == 0.0
    assert [r.id for r in unsure.summary.ranked] == ["warsaw", "berlin"]
    assert unsure.summary.space.constrained is False  # a soft constraint doesn't shape the space
    # The threshold is an option.
    lower = solve(
        [clue(1, poland, status="proposed", confidence=0.6)],
        cands,
        options=Options(enforce_min_confidence=0.5),
    )
    assert gone(lower) == {"berlin": "C01#0:country_in"}


def test_score_parts_add_up_and_follow_13_4_1() -> None:
    clues = [
        clue(1),  # accepted: counts 1
        clue(2, status="proposed", confidence=0.8),  # counts 0.5 x 0.8
        clue(3, status="rejected"),  # counts nothing
        clue(4, {"kind": "country_in", "value": ["DE"]}, status="proposed", confidence=0.4),  # soft
    ]
    cands = [
        cand("warsaw", confidence=0.6, supports=["C01", "C02", "C03", "C01"], contradicts=["C04"]),
        cand("berlin", confidence=0.9, supports=["C02"], contradicts=["C01", "nope"]),
        cand("paris", confidence=0.2),
    ]
    sol = solve(clues, cands, prior={"paris": 1.0})
    parts = {sc.id: sc.score_parts for sc in sol.scores}
    assert parts["warsaw"] == {
        "support": 1.4,
        "contradict": -0.2,
        "soft_constraints": 0.0,
        "confidence": 0.6,
        "prior": 0.0,
    }
    assert parts["berlin"] == {
        "support": 0.4,
        "contradict": -1.0,
        "soft_constraints": 0.0,
        "confidence": 0.9,
        "prior": 0.0,
    }
    assert parts["paris"] == {
        "support": 0.0,
        "contradict": 0.0,
        "soft_constraints": -0.2,
        "confidence": 0.2,
        "prior": 0.0,
    }
    for sc in sol.scores:
        assert sc.score == pytest.approx(sum(sc.score_parts.values()), abs=1e-9)
        assert set(sc.score_parts) == {"support", "contradict", "soft_constraints", "confidence", "prior"}
    assert [(r.id, r.rank, r.score) for r in sol.summary.ranked] == [
        ("warsaw", 1, 1.8),
        ("berlin", 2, 0.3),
        ("paris", 3, 0.0),
    ]
    # The prior has a slot with weight 0 until GEO-018; with a weight it moves the ranking.
    with_prior = solve(clues, cands, prior={"paris": 1.0}, options=Options(w_prior=2.0))
    assert {sc.id: sc.score_parts["prior"] for sc in with_prior.scores}["paris"] == 2.0
    assert [r.id for r in with_prior.summary.ranked] == ["paris", "warsaw", "berlin"]


def test_ties_and_decided_candidates() -> None:
    cands = [
        cand("b", 21.0, 52.0),
        cand("a", 21.0, 52.0),
        cand("c", 21.0, 52.0, confidence=0.5, supports=[]),
        cand("rejected", 21.0, 52.0, status="rejected", confidence=1.0),
        cand("confirmed", 21.0, 52.0, status="confirmed", confidence=1.0),
        cand("was-out", 13.4, 52.5, status="eliminated", eliminated_by="C09#0:country_in"),
    ]
    sol = solve([], cands)
    # Equal scores rank by ID; the operator's decisions aren't ranked; a candidate nothing rules
    # out any more is back in play.
    assert [r.id for r in sol.summary.ranked] == ["a", "b", "c", "was-out"]
    ranks = {sc.id: sc.rank for sc in sol.scores}
    assert ranks["rejected"] is None and ranks["confirmed"] is None and ranks["was-out"] == 4


def test_every_elimination_names_one_constraint_and_one_clue() -> None:
    clues = [
        clue(1, {"kind": "driving_side", "value": "right"}, {"kind": "lat_band", "value": [40, 60]}),
        clue(2, {"kind": "biome", "value": [4, 5]}, status="proposed", confidence=0.9),
        clue(3, {"kind": "country_not_in", "value": ["DE"]}, status="proposed", confidence=0.75),
    ]
    sol = solve(clues, places())
    assert kept(sol) == {"warsaw", "paris", "simferopol"}
    clue_ids = {c.id for c in clues}
    for sc in sol.scores:
        if sc.eliminated_by is None:
            continue
        m = re.fullmatch(r"(C\d\d)#(\d+):([a-z_]+)", sc.eliminated_by)
        assert m, sc.eliminated_by
        assert m[1] in clue_ids and m[3] in CONSTRAINT_KINDS
        assert clues[[c.id for c in clues].index(m[1])].constraints[int(m[2])]["kind"] == m[3]
    listed = {e.id: (e.by, e.clue_id, e.kind) for e in sol.summary.eliminated}
    assert listed["london"] == ("C01#0", "C01", "driving_side")
    assert listed["manaus"] == ("C01#1", "C01", "lat_band")  # the first enforced constraint it breaks
    assert listed["berlin"] == ("C03#0", "C03", "country_not_in")
    assert sol.summary.text.startswith(f"eliminated {len(listed)} of {len(PLACES)} candidates: ")


def test_an_unreadable_constraint_is_reported_and_skipped() -> None:
    broken = clue(
        1,
        {"kind": "country_in", "value": ["Poland"]},
        {"kind": "teleport", "value": 1},
        {"kind": "lat_band", "value": [40, 60]},
    )
    sol = solve([broken], places("warsaw", "manaus"))
    assert roles(sol) == {"C01#0": "invalid", "C01#1": "invalid", "C01#2": "enforced"}
    assert gone(sol) == {"manaus": "C01#2:lat_band"}


def test_area_candidates() -> None:
    mazovia = cand("mazovia", geom=box(19.5, 51.5, 22.5, 53.0))
    straddles = cand("oder", geom=box(14.0, 52.0, 15.0, 52.6))  # both sides of the German-Polish border
    multi = cand(
        "two-islands",
        geom={
            "type": "MultiPolygon",
            "coordinates": [
                box(-0.5, 51.3, 0.2, 51.7)["coordinates"],
                box(2.2, 48.8, 2.5, 48.9)["coordinates"],
            ],
        },
    )
    cands = [mazovia, straddles, multi]
    assert kept(solve([clue(1, {"kind": "country_in", "value": ["PL"]})], cands)) == {"mazovia", "oder"}
    assert kept(solve([clue(1, {"kind": "country_not_in", "value": ["PL"]})], cands)) == {
        "oder",
        "two-islands",
    }
    assert kept(solve([clue(1, {"kind": "driving_side", "value": "left"})], cands)) == {"two-islands"}
    assert kept(solve([clue(1, {"kind": "lat_band", "value": [52.9, 60]})], cands)) == {"mazovia"}
    assert kept(solve([clue(1, {"kind": "not_within", "value": box(19, 51, 23, 54)})], cands)) == {
        "oder",
        "two-islands",
    }
    sol = solve([], cands)
    assert sol.countries == {"mazovia": ["PL"], "oder": ["DE", "PL"], "two-islands": ["FR", "GB"]}


# ---------- determinism, speed, output size ----------


def _many(n: int, seed: int = 7) -> list[CandidateView]:
    rng = random.Random(seed)
    return [
        cand(
            f"K{i:03d}",
            rng.uniform(-180, 180),
            rng.uniform(-60, 75),
            radius=rng.choice([None, 500.0, 25_000.0]),
            confidence=round(rng.random(), 2),
        )
        for i in range(n)
    ]


HEAVY = [
    clue(1, {"kind": "driving_side", "value": "right"}),
    clue(2, {"kind": "country_not_in", "value": ["US", "CA", "MX"]}),
    clue(3, {"kind": "biome", "value": [4, 5, 8]}),
    clue(4, {"kind": "lat_band", "value": [35, 60]}),
    clue(
        5,
        {"kind": "country_in", "value": ["PL", "CZ", "SK", "UA", "BY", "LT", "DE", "RU"]},
        status="proposed",
        confidence=0.8,
    ),
    clue(6, {"kind": "country_in", "value": ["FR"]}, status="proposed", confidence=0.75),
    clue(7, {"kind": "country_in", "value": ["PL"]}, status="proposed", confidence=0.4),
    clue(
        8,
        {
            "kind": "sun",
            "value": {
                "azimuth_deg": 200,
                "tolerance_deg": 30,
                "time_from": "2024-05-01T08:00:00Z",
                "time_to": "2024-05-01T16:00:00Z",
            },
        },
        status="proposed",
        confidence=0.5,
    ),
]


def test_the_same_input_always_gives_the_same_ranking() -> None:
    cands = _many(60)
    first = solve(HEAVY, cands)
    rng = random.Random(1)
    for _ in range(3):
        solver.clear_cache()
        clues, shuffled = HEAVY[:], cands[:]
        rng.shuffle(clues)
        rng.shuffle(shuffled)
        again = solve(clues, shuffled)
        assert again.summary.digest == first.summary.digest
        assert again.summary.model_dump() == first.summary.model_dump()
        assert [sc.model_dump() for sc in again.scores] == [sc.model_dump() for sc in first.scores]
        assert again.space_geojson() == first.space_geojson()
    # A changed input changes the digest.
    assert solve(HEAVY, cands[:-1]).summary.digest != first.summary.digest
    assert solve(HEAVY[:-1], cands).summary.digest != first.summary.digest


def test_200_candidates_in_under_a_second() -> None:
    solver.layers()  # read once per process
    solver.clear_cache()
    cands = _many(200)
    started = time.perf_counter()
    sol = solve(HEAVY, cands)
    took = time.perf_counter() - started
    assert sol.summary.candidates == 200 and sol.summary.eliminated
    assert took < 1.0, f"{took:.2f} s"


def test_the_drawn_space_stays_small_enough_to_send() -> None:
    sol = solve([clue(1, {"kind": "driving_side", "value": "right"})], [])
    assert sol.space is not None
    assert int(shapely.get_num_coordinates(sol.space).sum()) <= Options().max_space_vertices
    geo = sol.space_geojson()
    assert geo is not None and geo["type"] == "MultiPolygon" and len(json.dumps(geo)) < 1_000_000
    assert sol.summary.space.area_km2 == pytest.approx(
        510e6 - 23.5e6, rel=0.02
    )  # the world minus the left-driving countries
    tiny = solve(
        [clue(1, {"kind": "driving_side", "value": "right"})], [], options=Options(max_space_vertices=2_000)
    )
    assert tiny.space is not None and int(shapely.get_num_coordinates(tiny.space).sum()) <= 2_000
