"""demo_geolocate tests (08 §3 GEO; GEO-011): a scripted round uses `ctx.geoint` the way a real
agent round does, and never a model or the network."""

from __future__ import annotations

from datetime import UTC, datetime
from typing import Any

import pytest
from pydantic import ValidationError

from heimdall.adapters.demo_geolocate import ADAPTER
from heimdall.adapters.demo_geolocate.adapter import AI, DemoGeolocate, DemoRound, RoundInput
from heimdall.adapters.demo_geolocate.script import DEFAULT_SCRIPT, RoundScript, fill, parse_script
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput, ParseError
from heimdall.geoint.types import (
    GeointState,
    InvestigationView,
    StepView,
    ToolBox,
    ToolOffer,
    ToolRequest,
    Usage,
)

INV = "01JF6Z0000000000000000000A"
SUBJECT = "a" * 64
CAPTURED = "b" * 64
WARSAW = {"type": "Point", "coordinates": [21.0122, 52.2297]}


def state(*steps: StepView) -> GeointState:
    now = datetime.now(UTC)
    inv = InvestigationView(
        id=INV,
        case_id="case",
        subject_sha256=SUBJECT,
        subject_kind="image",
        title="t",
        status="running",
        mode="autopilot",
        budget={},
        used={},
        skills=[],
        created_at=now,
        updated_at=now,
    )
    return GeointState(investigation=inv, clues=[], candidates=[], steps=list(steps), steps_total=len(steps))


def toolbox(*tools: str) -> ToolBox:
    return ToolBox(
        round=1,
        mode="autopilot",
        tools=[ToolOffer(tool=t, title=t, approval="auto", input_schema={}) for t in tools],
        outside_tools="ask",
        rounds_left=7,
        tool_calls_left=30,
        input_tokens_left=400_000,
    )


def result_step(seq: int, call: str, round: int, status: str, evidence: list[str]) -> StepView:
    payload: dict[str, Any] = {
        "call_id": call,
        "round": round,
        "tool": "media_crop",
        "input": {},
        "status": status,
        "evidence": [{"sha256": e, "mime": "image/png", "size": 10} for e in evidence],
    }
    return StepView(
        id=seq,
        investigation_id=INV,
        seq=seq,
        kind="tool_result",
        payload=payload,
        run_id=None,
        job_id=None,
        ts=datetime.now(UTC),
    )


def context(adapter: DemoGeolocate, *steps: StepView, config: dict[str, Any] | None = None) -> FakeContext:
    return FakeContext(
        adapter, geoint_state=state(*steps), toolbox=toolbox("media_crop", "media_metadata"), config=config
    )


def calls(ctx: FakeContext, name: str) -> list[dict[str, Any]]:
    return [c[2] for c in ctx.fake_geoint.calls if c[0] == name]


def test_meta_is_an_ai_adapter_that_calls_nothing() -> None:
    meta = ADAPTER.meta
    assert (meta.name, meta.kind, meta.source_key) == ("demo_geolocate", "ai", "demo_geolocate")
    assert meta.config == {"script": ""} and meta.requires == []


async def test_geo011_the_default_script_asks_for_a_tool_then_is_done() -> None:
    ctx = context(ADAPTER)
    summary = await ADAPTER.run(ctx, RoundInput(investigation_id=INV, round=1))
    assert summary.results == 1
    [step] = calls(ctx, "add_step")
    assert step["kind"] == "triage"
    assert step["payload"]["tools_on_offer"] == ["media_crop", "media_metadata"]
    assert step["payload"]["tool_results"] == []
    [end] = calls(ctx, "finish_round")
    assert end["done"] is None
    assert end["tool_calls"] == [
        ToolRequest(tool="media_metadata", input={"media_sha256": SUBJECT}, reason="demo: read metadata")
    ]
    assert ctx.results == [DemoRound(round=1, tool_calls=1)]

    ctx = context(ADAPTER, result_step(1, "1.1", 1, "succeeded", []))
    await ADAPTER.run(ctx, RoundInput(investigation_id=INV, round=2))
    [step] = calls(ctx, "add_step")
    assert step["kind"] == "round"
    assert step["payload"]["tool_results"] == [
        {"call_id": "1.1", "tool": "media_crop", "status": "succeeded"}
    ]
    [clues] = calls(ctx, "add_clues")
    assert clues["ai"] == AI and clues["clues"][0].type == "other"
    [end] = calls(ctx, "finish_round")
    assert end == {"tool_calls": [], "done": "the demo script has nothing left to try"}


async def test_geo011_a_round_past_the_script_says_it_is_done() -> None:
    adapter = DemoGeolocate([RoundScript(note="only one")])
    ctx = context(adapter)
    await adapter.run(ctx, RoundInput(investigation_id=INV, round=2))
    assert calls(ctx, "finish_round") == [{"tool_calls": [], "done": "the script has no more rounds"}]
    assert ctx.results == [DemoRound(round=2, done="the script has no more rounds")]


async def test_geo011_a_round_writes_findings_reports_tokens_and_fills_placeholders() -> None:
    script = [
        RoundScript(),
        RoundScript(
            note="read the crop",
            clues=[{"type": "text", "summary": "a street name"}],  # type: ignore[list-item]
            candidates=[{"geom": WARSAW, "radius_m": 500, "supports": ["$clues"]}],  # type: ignore[list-item]
            tools=[
                ToolRequest(tool="media_crop", input={"image_sha256": "$last_evidence", "of": ["$subject"]})
            ],
            input_tokens=1200,
        ),
    ]
    adapter = DemoGeolocate(script)
    previous = [
        result_step(1, "1.1", 1, "succeeded", [CAPTURED]),
        result_step(2, "1.2", 1, "failed", []),
        result_step(3, "0.1", 0, "succeeded", ["c" * 64]),  # not the last round's
    ]
    ctx = context(adapter, *previous)
    await adapter.run(ctx, RoundInput(investigation_id=INV, round=2))

    [step] = calls(ctx, "add_step")
    assert [r["status"] for r in step["payload"]["tool_results"]] == ["succeeded", "failed"]
    [candidates] = calls(ctx, "add_candidates")
    assert candidates["candidates"][0].supports == ["clue-1"] and candidates["ai"] == AI
    [update] = calls(ctx, "update")
    assert update["used"] == Usage(input_tokens=1200) and update["status"] is None
    [end] = calls(ctx, "finish_round")
    assert end["tool_calls"][0].input == {"image_sha256": CAPTURED, "of": [SUBJECT]}
    assert ctx.results == [DemoRound(round=2, clues=1, candidates=1, tool_calls=1)]


async def test_geo011_a_scripted_failure_fails_the_round_after_its_trail_step() -> None:
    adapter = DemoGeolocate([RoundScript(note="about to fail", fail="the model gave no answer")])
    ctx = context(adapter)
    with pytest.raises(ParseError, match="the model gave no answer"):
        await adapter.run(ctx, RoundInput(investigation_id=INV, round=1))
    assert len(calls(ctx, "add_step")) == 1 and calls(ctx, "finish_round") == []


async def test_geo011_a_cancelled_round_ends_nothing() -> None:
    adapter = DemoGeolocate([RoundScript(wait_s=30, done="never said")])
    ctx = context(adapter)
    ctx.cancelled.set()
    summary = await adapter.run(ctx, RoundInput(investigation_id=INV, round=1))
    assert "cancelled" in summary.message and calls(ctx, "finish_round") == [] and ctx.results == []


async def test_the_script_comes_from_config_when_not_given() -> None:
    script = '[{"note": "from config", "done": "configured"}]'
    ctx = context(ADAPTER, config={"script": script})
    await ADAPTER.run(ctx, RoundInput(investigation_id=INV, round=1))
    assert calls(ctx, "finish_round") == [{"tool_calls": [], "done": "configured"}]


def test_parse_script() -> None:
    assert parse_script("") is DEFAULT_SCRIPT and parse_script(None) is DEFAULT_SCRIPT
    assert parse_script([{"note": "a"}])[0].note == "a"
    for bad in ("not json", '{"note": "a"}', '[{"surprise": 1}]', '[{"wait_s": -1}]'):
        with pytest.raises(InvalidInput, match="not a list of rounds"):
            parse_script(bad)


def test_fill_needs_evidence_for_last_evidence() -> None:
    assert fill({"a": ["$subject", 1]}, subject=SUBJECT, last_evidence=None) == {"a": [SUBJECT, 1]}
    with pytest.raises(ParseError, match="captured nothing"):
        fill({"image": "$last_evidence"}, subject=SUBJECT, last_evidence=None)


def test_round_input_is_what_the_runtime_gives() -> None:
    assert RoundInput.model_validate({"investigation_id": INV, "round": 3}).round == 3
    for bad in ({"investigation_id": "nope", "round": 1}, {"investigation_id": INV, "round": 0}):
        with pytest.raises(ValidationError):
            RoundInput.model_validate(bad)
