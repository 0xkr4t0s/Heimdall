"""The geolocation workbench vocabulary (13 §5.3, §5.4; GEO-010): closed lists that match doc 13,
and constraint values checked before they reach the solver."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any, get_args

import pytest
from pydantic import TypeAdapter, ValidationError

from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import ParseError
from heimdall.geoint.types import (
    CLUE_TYPES,
    CONSTRAINT_KINDS,
    CandidateIn,
    ClueIn,
    Constraint,
    GeointState,
    InvestigationView,
)

DOC = (Path(__file__).parents[3] / "docs" / "13-geolocation.md").read_text()
CONSTRAINT = TypeAdapter(Constraint)


def _section(title: str) -> str:
    start = DOC.index(title)
    return DOC[start : DOC.index("\n#", start + 1)]


def test_clue_types_match_doc_13() -> None:
    body = re.sub(r"\([^)]*\)", "", _section("### 5.3 Clue types").split("\n", 2)[2])  # drop notes
    assert tuple(re.findall(r"`([a-z_]+)`", body)) == CLUE_TYPES


def test_constraint_kinds_match_doc_13() -> None:
    rows = re.findall(r"^\| `([a-z_]+)` \|", _section("### 5.4 Constraint vocabulary"), flags=re.M)
    assert tuple(rows) == CONSTRAINT_KINDS
    union = get_args(get_args(Constraint)[0])
    assert {get_args(m.model_fields["kind"].annotation)[0] for m in union} == set(CONSTRAINT_KINDS)


@pytest.mark.parametrize(
    "value",
    [
        {"kind": "country_in", "value": ["pl", "PL", "de"]},
        {"kind": "country_not_in", "value": ["GB"]},
        {"kind": "within", "value": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}},
        {"kind": "lat_band", "value": [-10, 35.5]},
        {"kind": "biome", "value": [4, 12]},
        {
            "kind": "near_feature",
            "value": {"tags": {"railway": "rail"}, "co_occurs": [{"tags": {"waterway": None}}]},
        },
        {"kind": "sun", "value": {"azimuth_deg": 210, "time_from": "2024-06-01T10:00:00Z"}},
        {"kind": "driving_side", "value": "left"},
        {"kind": "time_range", "value": {"latest": "2019-12-31T00:00:00Z"}},
        {"kind": "viewpoint", "value": {"point": [7.65, 45.97], "heading_deg": 300}},
    ],
)
def test_constraints_accepted(value: dict[str, Any]) -> None:
    CONSTRAINT.validate_python(value)


def test_country_sets_are_normalised() -> None:
    assert CONSTRAINT.validate_python({"kind": "country_in", "value": ["pl", "PL", "de"]}).value == [
        "DE",
        "PL",
    ]


@pytest.mark.parametrize(
    "value",
    [
        {"kind": "country_in", "value": []},
        {"kind": "country_in", "value": ["POL"]},
        {"kind": "within", "value": {"type": "Point", "coordinates": [0, 0]}},
        {"kind": "within", "value": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1]]]}},
        {"kind": "lat_band", "value": [10, -10]},
        {"kind": "lat_band", "value": [0, 95]},
        {"kind": "biome", "value": [15]},
        {"kind": "near_feature", "value": {"tags": {}}},
        {"kind": "sun", "value": {"azimuth_deg": 360}},
        {"kind": "driving_side", "value": "middle"},
        {"kind": "time_range", "value": {}},
        {
            "kind": "time_range",
            "value": {"earliest": "2020-01-01T00:00:00Z", "latest": "2019-01-01T00:00:00Z"},
        },
        {"kind": "viewpoint", "value": {"point": [200, 0], "heading_deg": 10}},
        {"kind": "teleport", "value": 1},
        {"kind": "driving_side", "value": "left", "weight": 2},
    ],
)
def test_constraints_refused(value: dict[str, Any]) -> None:
    with pytest.raises(ValidationError):
        CONSTRAINT.validate_python(value)


def test_clue_and_candidate_shapes() -> None:
    ClueIn(type="bollard", bbox=[0, 0, 1, 1], skill="bollards@2.10.0", confidence=1)
    for bad in (
        {"type": "bollard", "bbox": [0, 0, 1.2, 1]},
        {"type": "bollard", "bbox": [0.5, 0, 0.5, 1]},
        {"type": "bollard", "skill": "bollards"},
        {"type": "bollard", "confidence": 1.5},
        {"type": "bollard", "frame_sha256": "ABC"},
    ):
        with pytest.raises(ValidationError):
            ClueIn.model_validate(bad)
    CandidateIn.model_validate({"geom": {"type": "Point", "coordinates": [-73.98, 40.75]}, "radius_m": 50})
    with pytest.raises(ValidationError):
        CandidateIn.model_validate({"geom": {"type": "Point", "coordinates": [40.75, -95]}})
    with pytest.raises(ValidationError):
        CandidateIn.model_validate({"geom": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}})


class _Probe(Adapter):
    meta = AdapterMeta(
        name="probe",
        version="1.0.0",
        kind="ai",
        title="Probe",
        source_key="llm",
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        state = await ctx.read_geoint(inp)
        [cid] = await ctx.geoint.add_clues(state.investigation.id, [ClueIn(type="script")], ai={"model": "m"})
        await ctx.geoint.add_step(state.investigation.id, "round", {"clues": [cid]})
        return RunSummary(message=cid)


async def test_fake_context_records_geoint_writes() -> None:
    from datetime import UTC, datetime

    now = datetime.now(UTC)
    inv = InvestigationView(
        id="inv",
        case_id="case",
        subject_sha256="a" * 64,
        subject_kind="image",
        title="t",
        status="open",
        mode="step",
        budget={},
        used={},
        skills=[],
        created_at=now,
        updated_at=now,
    )
    ctx = FakeContext(
        _Probe(),
        geoint_state=GeointState(investigation=inv, clues=[], candidates=[], steps=[], steps_total=0),
    )
    assert (await _Probe().run(ctx, "inv")).message == "clue-1"
    assert [c[0] for c in ctx.fake_geoint.calls] == ["add_clues", "add_step"]
    with pytest.raises(ParseError):
        await ctx.read_geoint("other")
    with pytest.raises(ParseError):
        await ctx.geoint.add_clues("inv", [], ai={})
