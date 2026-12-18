"""Parity fixtures for the `heimdall-geoint-types` crate (card R6, ADR-0043), written by the Python
reference (`heimdall/geoint/types.py`, `vocab.py`).

The Rust tests in `crates/heimdall-geoint-types/tests/parity.rs` read what this writes and must agree
with it. Run it from the repository root whenever the Python reference or the case list changes:

    PYTHONPATH=backend uv run --no-project --python 3.13 --with pydantic==2.13.5 \
        --with followthemoney==4.11.0 python scripts/rust_parity/geoint_types_fixtures.py

What it writes:
- `vocab.json`: the closed lists.
- `scalars.json`: how pydantic reads a float, an int, a bool and a datetime field from the values a
  decoded JSON body can hold, and how it writes them back.
- `models.json`: for every model and union, hand-written valid inputs and inputs made from them by
  seeded random mutations, each with Python's verdict and, when accepted, `model_dump(mode="json")`.
- `tool_results.json`: `tool_results()` over a list of steps.

Inputs are validated the way the reference receives them: decoded JSON handed to `validate_python`
(FastAPI bodies and the run context both work that way). Every value is made up; the seed is fixed,
so a rerun writes the same files.
"""

from __future__ import annotations

import copy
import json
import random
from datetime import datetime
from pathlib import Path
from typing import Any

from pydantic import BaseModel, TypeAdapter, ValidationError

from heimdall.geoint import types, vocab

OUT = Path(__file__).resolve().parents[2] / "crates" / "heimdall-geoint-types" / "tests" / "fixtures"
SEED = 20261218
MUTANTS_PER_BASE = 40

SHA = "ab" * 32
ULID = "01JFZ5W5D7Y3K6T6A0B1C2D3E4"
TS = "2026-12-18T10:00:00Z"

POLY = {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}
MULTI = {
    "type": "MultiPolygon",
    "coordinates": [[[[10, 10], [11, 10], [11, 11.5], [10, 10]]], [[[-5, -5], [-4, -5], [-4, -4], [-5, -5, 3]]]],
}
POINT = {"type": "Point", "coordinates": [-73.98, 40.75]}

CONSTRAINTS: list[dict[str, Any]] = [
    {"kind": "country_in", "value": ["pl", "PL", "de", " fr "]},
    {"kind": "country_not_in", "value": ["GB"]},
    {"kind": "country_in", "value": ["\u00df", " pl\x1c", "Gb"]},  # "ß".upper() is "SS"; \x1c is space to str.strip
    {"kind": "within", "value": POLY},
    {"kind": "not_within", "value": MULTI},
    {"kind": "lat_band", "value": [-10, 35.5]},
    {"kind": "biome", "value": [4, 12, 4]},
    {"kind": "near_feature", "value": {"tags": {"railway": "rail"}, "co_occurs": [{"tags": {"waterway": None}}]}},
    {"kind": "near_feature", "value": {"tags": {"amenity": "place_of_worship", "name": None}, "distance_m": 50}},
    {"kind": "sun", "value": {"azimuth_deg": 210, "time_from": "2024-06-01T10:00:00Z"}},
    {
        "kind": "sun",
        "value": {
            "azimuth_deg": 0,
            "elevation_deg": -5.5,
            "tolerance_deg": 90,
            "time_from": "2024-06-01T10:00:00",
            "time_to": "2024-06-01T12:00:00+02:00",
        },
    },
    {"kind": "driving_side", "value": "left"},
    {"kind": "time_range", "value": {"latest": "2019-12-31T00:00:00Z"}},
    {"kind": "time_range", "value": {"earliest": "2019-01-01", "latest": "2019-12-31T00:00:00Z"}},
    {"kind": "viewpoint", "value": {"point": [7.65, 45.97], "heading_deg": 300}},
    {"kind": "viewpoint", "value": {"point": [7.65, 45.97, 1200], "heading_deg": 0, "tolerance_deg": 180, "fov_deg": 60}},
]

CLUE = {
    "type": "bollard",
    "value": {"style": "white post, red band"},
    "summary": "Bollard with a red band",
    "bbox": [0.1, 0.2, 0.3, 0.4],
    "frame_sha256": SHA,
    "confidence": 0.8,
    "constraints": [CONSTRAINTS[0], CONSTRAINTS[4]],
    "skill": "bollards@2.10.0",
    "evidence_sha256": SHA,
}

CANDIDATE = {
    "geom": POINT,
    "radius_m": 50,
    "label": "Times Square",
    "confidence": 0.7,
    "supports": [ULID],
    "contradicts": [],
    "reasoning": "Signage and the yellow cabs.",
}

TOOL_CALL = {
    "id": "2.1",
    "round": 2,
    "tool": "geo_overpass",
    "input": {"query": "x"},
    "reason": "find the church",
    "outside": False,
    "state": "running",
    "job_id": ULID,
    "requested_by": ULID,
}

WAIT = {"reason": "outside_tools", "detail": "two calls held", "tools": ["revimg_yandex"], "since": TS}

AGENT = {
    "round": 2,
    "phase": "tools",
    "round_job_id": ULID,
    "once": False,
    "paused": False,
    "calls": [TOOL_CALL],
    "budget_stop": False,
    "done": None,
    "wait": WAIT,
    "outside_tools": "ask",
    "outside_tools_allowed_at": None,
    "ledger_input_tokens": 1200,
    "ledger_output_tokens": 300,
}

TOOL_OFFER = {"tool": "geo_overpass", "title": "OpenStreetMap features", "approval": "auto", "input_schema": {"type": "object"}}

TOOL_RESULT = {
    "call_id": "2.1",
    "round": 2,
    "tool": "geo_overpass",
    "input": {"query": "x"},
    "reason": "find the church",
    "status": "succeeded",
    "detail": "",
    "error_class": None,
    "summary": "3 hits",
    "results": [{"kind": "geo.features", "payload": {"n": 3}}],
    "results_total": 1,
    "evidence": [{"sha256": SHA, "mime": "image/png", "size": 1024}],
    "evidence_total": 1,
    "job_id": ULID,
    "run_id": ULID,
}

FEATURE_HITS = {
    "value": {"tags": {"railway": "rail"}},
    "searched": POLY,
    "points": [[0.5, 0.5], [0.25, 0.75, 10]],
    "truncated": False,
}

SOLVER_SUMMARY = {
    "digest": SHA,
    "text": "2 candidates in play, 1 ruled out",
    "constraints": [
        {"ref": f"{ULID}#0", "clue_id": ULID, "index": 0, "kind": "country_in", "role": "enforced", "weight": 1.0, "note": ""}
    ],
    "conflicts": [{"a": f"{ULID}#0", "b": f"{ULID}#1", "what": "space", "pairwise": True}],
    "space": {"constrained": True, "empty": False, "bbox": [14.1, 49.0, 24.2, 54.9], "area_km2": 312000.5, "country_count": 1, "countries": ["PL"]},
    "time": {"earliest": "2019-01-01T00:00:00Z", "latest": None, "empty": False},
    "candidates": 2,
    "ranked": [{"id": ULID, "rank": 1, "score": 0.75}],
    "eliminated": [{"id": ULID, "by": f"{ULID}#0", "clue_id": ULID, "kind": "country_in"}],
    "newly_eliminated": [ULID],
    "restored": [],
}

CLUE_VIEW = {
    "id": ULID,
    "investigation_id": ULID,
    "frame_sha256": None,
    "type": "script",
    "value": {"text": "Ulica"},
    "summary": "Polish street name",
    "bbox": [0.1, 0.1, 0.2, 0.2],
    "origin": "ai",
    "status": "proposed",
    "confidence": 0.5,
    "constraints": [{"kind": "country_in", "value": ["PL"]}],
    "skill": None,
    "run_id": ULID,
    "evidence_sha256": None,
    "ai_meta": {"model": "m"},
    "created_at": TS,
    "decided_at": None,
}

CANDIDATE_VIEW = {
    "id": ULID,
    "investigation_id": ULID,
    "geom": POINT,
    "radius_m": 50.0,
    "label": "x",
    "reasoning": "",
    "rank": 1,
    "score": 0.5,
    "score_parts": {"clues": 0.5},
    "confidence": 0.5,
    "status": "proposed",
    "eliminated_by": None,
    "supports": [],
    "contradicts": [],
    "origin": "ai",
    "run_id": None,
    "ai_meta": None,
    "entity_id": None,
    "created_at": TS,
    "decided_at": "2026-12-18T11:00:00.250000+00:00",
}

STEP_VIEW = {
    "id": 7,
    "investigation_id": ULID,
    "seq": 3,
    "kind": "tool_result",
    "payload": TOOL_RESULT,
    "run_id": None,
    "job_id": ULID,
    "ts": TS,
}

INVESTIGATION_VIEW = {
    "id": ULID,
    "case_id": ULID,
    "subject_sha256": SHA,
    "subject_kind": "image",
    "title": "Where is this?",
    "status": "running",
    "mode": "autopilot",
    "budget": {"max_rounds": 10},
    "used": {"rounds": 2},
    "skills": ["bollards@2.10.0"],
    "agent": AGENT,
    "created_at": TS,
    "updated_at": TS,
}

# name -> (what Python validates with, hand-written valid or edge inputs)
MODELS: dict[str, tuple[Any, list[Any]]] = {
    "Geometry": (types.Geometry, [POINT, POLY, MULTI, {"type": "Point", "coordinates": [180, -90, 5]}]),
    "Area": (types.Area, [POLY, MULTI]),
    "Constraint": (types.Constraint, CONSTRAINTS),
    "ClueIn": (
        types.ClueIn,
        [
            CLUE,
            {"type": "script"},
            {"type": "other", "bbox": None, "skill": None},
            {"type": "text", "skill": "street-signs@\u0661.0.0\n"},  # re.match: \d is Unicode, $ allows a final newline
        ],
    ),
    "CandidateIn": (types.CandidateIn, [CANDIDATE, {"geom": MULTI}, {"geom": POLY, "radius_m": None}]),
    "CandidateScore": (
        types.CandidateScore,
        [
            {"id": ULID, "rank": 1, "score": 0.9, "score_parts": {"clues": 0.6, "prior": 0}, "eliminated_by": None},
            {"id": ULID, "eliminated_by": f"{ULID}#0:country_in"},
        ],
    ),
    "Usage": (types.Usage, [{"rounds": 1, "tool_calls": 2, "input_tokens": 3, "output_tokens": 4}, {}]),
    "Budget": (types.Budget, [{"max_rounds": 10, "max_tool_calls": 40, "max_input_tokens": 2_000_000}]),
    "ToolRequest": (types.ToolRequest, [{"tool": "media_crop", "input": {"bbox": [0, 0, 1, 1]}, "reason": "zoom"}, {"tool": "x"}]),
    "ToolCall": (types.ToolCall, [TOOL_CALL, {"id": "1.1", "round": 1, "tool": "t", "input": {}}]),
    "Wait": (types.Wait, [WAIT, {"reason": "budget.rounds", "since": "2026-12-18T10:00:00.5+01:00"}]),
    "AgentState": (types.AgentState, [AGENT, {}, {"round": 1, "unknown": 1}]),
    "ToolOffer": (types.ToolOffer, [TOOL_OFFER]),
    "ToolBox": (
        types.ToolBox,
        [
            {
                "round": 1,
                "mode": "step",
                "tools": [TOOL_OFFER],
                "outside_tools": "allowed",
                "rounds_left": 9,
                "tool_calls_left": 39,
                "input_tokens_left": 100000,
            }
        ],
    ),
    "ToolEvidence": (types.ToolEvidence, [{"sha256": SHA, "mime": "image/jpeg", "size": 5}]),
    "ToolResult": (types.ToolResult, [TOOL_RESULT, {"call_id": "1.1", "round": 1, "tool": "t", "input": {}, "status": "refused"}]),
    "FeatureHits": (types.FeatureHits, [FEATURE_HITS, {"value": {"tags": {"a": None}, "distance_m": 10}, "searched": MULTI}]),
    "SolverFacts": (types.SolverFacts, [{"near_feature": [FEATURE_HITS]}, {}]),
    "SolverConstraint": (types.SolverConstraint, SOLVER_SUMMARY["constraints"]),
    "SolverConflict": (types.SolverConflict, SOLVER_SUMMARY["conflicts"]),
    "SolverSpace": (types.SolverSpace, [SOLVER_SUMMARY["space"], {"constrained": False, "empty": False}]),
    "SolverTime": (types.SolverTime, [SOLVER_SUMMARY["time"], {}]),
    "SolverElimination": (types.SolverElimination, SOLVER_SUMMARY["eliminated"]),
    "SolverRanked": (types.SolverRanked, SOLVER_SUMMARY["ranked"]),
    "SolverSummary": (types.SolverSummary, [SOLVER_SUMMARY]),
    "ClueView": (types.ClueView, [CLUE_VIEW]),
    "CandidateView": (types.CandidateView, [CANDIDATE_VIEW]),
    "StepView": (types.StepView, [STEP_VIEW]),
    "InvestigationView": (types.InvestigationView, [INVESTIGATION_VIEW, {k: v for k, v in INVESTIGATION_VIEW.items() if k != "agent"}]),
    "GeointState": (
        types.GeointState,
        [
            {
                "investigation": INVESTIGATION_VIEW,
                "clues": [CLUE_VIEW],
                "candidates": [CANDIDATE_VIEW],
                "steps": [STEP_VIEW],
                "steps_total": 1,
                "solver": SOLVER_SUMMARY,
            }
        ],
    ),
}

# Values a mutation puts in place of another: the scalars pydantic coerces, near misses, and shapes.
POOL: list[Any] = [
    0, 1, -1, 2, 3, 14, 15, 20, 90, 91, 100, 180, 359.9, 360, -90.5, 200, 1000, 50000, 50001, 5_000_001,
    0.0, 0.5, 1.0, 1.5, -0.0, 1e-9, 123456.75, 20_000_000, 2**40,
    "1", "0.5", " 2 ", "1_0", "3.0", "nan", "inf", "-inf", "abc", "", "yes", "off", "true",
    True, False, None, [], {}, [0], [0, 0], [0, 0, 0, 0], [1, 2, 3, 4], [0.1, 0.2, 0.3, 0.4], ["PL"],
    {"a": 1}, {"tags": {"x": None}},
    "2024-01-01T00:00:00Z", "2024-01-01", "2024-01-01 12:30+05:30", "1700000000", 1700000000, 1.7e12,
    "PL", "pl ", "POL", "left", "right", "middle", "script", "bollard", "step", "autopilot", "ask",
    "succeeded", "refused", "space", "time", "enforced", "auto", "needed", "held", "budget.tool_calls",
    "bollards@2.10.0", "Bollards@1.0", "bollards@2.10.0\n", "bollards@2.10.0\n\n", "\u00df", SHA, SHA.upper(), ULID, "x" * 301, "x" * 501,
    POINT, POLY, MULTI, CONSTRAINTS[3], CONSTRAINTS[10],
]


def paths(value: Any, prefix: tuple[Any, ...] = ()) -> list[tuple[Any, ...]]:
    """Every place in a JSON value, the root excluded."""
    out: list[tuple[Any, ...]] = []
    if isinstance(value, dict):
        for k, v in value.items():
            out.append((*prefix, k))
            out.extend(paths(v, (*prefix, k)))
    elif isinstance(value, list):
        for i, v in enumerate(value):
            out.append((*prefix, i))
            out.extend(paths(v, (*prefix, i)))
    return out


def mutate(rng: random.Random, value: Any) -> Any:
    value = copy.deepcopy(value)
    for _ in range(rng.choice((1, 1, 1, 2))):
        places = paths(value)
        if not places:
            return copy.deepcopy(rng.choice(POOL))
        place = rng.choice(places)
        parent = value
        for step in place[:-1]:
            parent = parent[step]
        last = place[-1]
        action = rng.random()
        if action < 0.12 and isinstance(parent, dict):
            del parent[last]
        elif action < 0.18 and isinstance(parent, dict):
            parent["zz_extra"] = copy.deepcopy(rng.choice(POOL))
        elif action < 0.24 and isinstance(parent, list):
            parent.append(copy.deepcopy(parent[last]))
        elif action < 0.30 and isinstance(parent, list):
            del parent[last]
        else:
            parent[last] = copy.deepcopy(rng.choice(POOL))
    return value


def verdict(adapter: TypeAdapter[Any], value: Any) -> dict[str, Any]:
    try:
        parsed = adapter.validate_python(value)
    except ValidationError:
        return {"input": value, "ok": False}
    out = json.loads(adapter.dump_json(parsed))  # what the API writes: inf and nan become null
    return {"input": value, "ok": True, "output": out}


def models() -> dict[str, list[dict[str, Any]]]:
    rng = random.Random(SEED)
    out: dict[str, list[dict[str, Any]]] = {}
    for name, (target, bases) in MODELS.items():
        adapter: TypeAdapter[Any] = TypeAdapter(target)
        cases = []
        for base in bases:
            first = verdict(adapter, base)
            assert first["ok"], (name, base)
            cases.append(first)
            for _ in range(MUTANTS_PER_BASE if len(bases) < 6 else 8):
                cases.append(verdict(adapter, mutate(rng, base)))
        out[name] = cases
    return out


SCALAR_INPUTS: list[Any] = [
    0, 1, -1, 2, 7, 1.0, 0.0, -0.0, 1.5, -2.5, 1e-7, 1e15, 1e18, 1e19, 9.3e18, 2**53 + 1, 2**63 - 1, -(2**63),
    True, False, None, [], {}, "", " ", "0", "1", "2", "-0", "+4", " 5 ", "3.0", "3.00", "3.", "+3.0", "-3.0",
    "3.0000000001", "1.5", " 2.5 ", ".5", "5.", "1e3", "1E-2", "1e", "1_000", "1__0", "_1", "1_", "1_.5",
    "1._5", "0_1", "1_000.000_1", "0x10", "inf", "-inf", "Infinity", "nan", "NaN", "abc", "١", "٣",
    "true", "True", "TRUE", "false", "yes", "Yes", " yes", "no", "on", "ON", "off", "t", "f", "F", "y", "n", "N",
    1700000000, -1, 1700000000.123456789, 1700000000123.5, 20_000_000_001, -20_000_000_001, 253402300799,
    1e11, 1.0000005, 2e10, 20_000_000_000, 20_000_000_000.5, 20_000_000_001.25, -62135596800, -1.5, -1.25,
    -20_000_000_001.5, 1e10 + 0.25, -0.5, 0.0000004, 1e17, 1e20, -1e20, "-1.5", "1700000000.", "1700000000.123456789",
    -20_000_000_000.5, -20_000_000_000.25, "-.5", ".5e3", ".", "-", "+", "1.e3", -2.75, -1e-7,
    "1700000000", "-1", "+1700000000", " 1700000000", "1.5e3", "1700000000.5",
    "2024-01-02T03:04:05Z", "2024-01-02T03:04:05z", "2024-01-02t03:04:05", "2024-01-02T03:04:05",
    "2024-01-02 03:04:05+02:00", "2024-01-02_03:04:05", "2024-01-02", "2024-01-02T03:04",
    "2024-01-02T03:04:05.123456789Z", "2024-01-02T03:04:05.1234567890123", "2024-01-02T03:04:05+0200",
    "2024-01-02T03:04:05.5-05:30", "2024-01-02T03:04:05,5", "2024-01-02T03:04:05.", "2024-01-02T03:04:05.000000Z",
    "2024-01-02T03:04:05+00:00", "2024-01-02T03:04:05-00:00", "2024-01-02T03:04:05+02", "2024-01-02T03:04:05+2:00",
    "2024-01-02T03:04:05+24:00", "2024-01-02T03:04:05+23:59", "2024-01-02T03:04:05+00:30", "2024-01-02T03:04:05-0130",
    "2024-01-02T03:04:05+02:00:00", "2024-01-02T24:00:00", "2024-01-02T23:59:60", "2024-01-02T23:60:00",
    "2024-02-29", "2023-02-29T00:00", "2024-02-30", "2024-13-01", "2024-00-10", "0000-01-01", "0001-01-01T00:00:00",
    "9999-12-31T23:59:59+01:00", "9999-12-31T23:59:59-01:00", "2024-1-02", "2024-01-02T3:04", "2024-01-02T03",
    "2024-01-02T03:04:05 Z", "2024-01-02T03:04:05Z ", "  2024-01-02", "2024-01-02X03:04", "2024/01/02",
    "2024-01-02T03:04:05.1", "2024-01-02T03:04:05.000001+05:45", "1969-12-31T23:59:59.999999-12:00",
]


def scalars() -> dict[str, list[dict[str, Any]]]:
    out: dict[str, list[dict[str, Any]]] = {}
    for name, target in (("float", float), ("int", int), ("bool", bool), ("datetime", datetime), ("str", str)):
        adapter: TypeAdapter[Any] = TypeAdapter(target)
        out[name] = [verdict(adapter, v) for v in SCALAR_INPUTS]
    return out


def tool_results_cases() -> list[dict[str, Any]]:
    def step(seq: int, kind: str, payload: dict[str, Any]) -> dict[str, Any]:
        return {**STEP_VIEW, "id": seq, "seq": seq, "kind": kind, "payload": payload}

    steps = [
        step(1, "round", {"clues": []}),
        step(2, "tool_result", {**TOOL_RESULT, "round": 1, "call_id": "1.1"}),
        step(3, "tool_result", {**TOOL_RESULT, "round": 2, "call_id": "2.1"}),
        step(4, "solver", SOLVER_SUMMARY),
        step(5, "tool_result", {**TOOL_RESULT, "round": 2, "call_id": "2.2", "status": "refused"}),
    ]
    views = [types.StepView.model_validate(s) for s in steps]
    out = []
    for rnd in (None, 1, 2, 3):
        got = types.tool_results(views, round=rnd)
        out.append({"steps": steps, "round": rnd, "output": [json.loads(r.model_dump_json()) for r in got]})
    return out


def vocabulary() -> dict[str, Any]:
    return {
        "clue_types": list(types.CLUE_TYPES),
        "constraint_kinds": list(types.CONSTRAINT_KINDS),
        "subject_kinds": list(types.SUBJECT_KINDS),
        "investigation_statuses": list(types.INVESTIGATION_STATUSES),
        "modes": list(types.MODES),
        "clue_origins": list(types.CLUE_ORIGINS),
        "candidate_origins": list(types.CANDIDATE_ORIGINS),
        "clue_statuses": list(types.CLUE_STATUSES),
        "candidate_statuses": list(types.CANDIDATE_STATUSES),
        "step_kinds": list(types.STEP_KINDS),
        "tools": sorted(vocab.TOOLS),
        "scene_tags": sorted(vocab.SCENE_TAGS),
        "any_scene": vocab.ANY_SCENE,
        "streetview_meta": vocab.STREETVIEW_META,
        "iso_alpha2": sorted(vocab.ISO_ALPHA2),
        "max_calls_per_round": types.MAX_CALLS_PER_ROUND,
    }


def write(name: str, value: Any) -> None:
    text = json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
    (OUT / name).write_text(text + "\n", encoding="utf-8")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    write("vocab.json", vocabulary())
    write("scalars.json", scalars())
    write("models.json", models())
    write("tool_results.json", tool_results_cases())


if __name__ == "__main__":
    assert issubclass(types.ClueIn, BaseModel)
    main()
