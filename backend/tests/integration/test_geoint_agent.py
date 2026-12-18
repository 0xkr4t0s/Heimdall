"""The geolocation agent runtime (08 §3 GEO; GEO-011, GEO-014; 13 §4, §6; ADR-0033).

A scripted agent (`demo_geolocate`) plays the rounds: no model, no network. Its tool calls are real
jobs of real adapters (`media_crop`) and of two stand-ins: an outside tool (`revimg_fake`) and a slow
local one (`geo_tiles`, replaced here).
"""

from __future__ import annotations

import asyncio
import io
import json
import time
from collections.abc import AsyncIterator, Sequence
from pathlib import Path
from typing import Any

import httpx
import pytest
from fastapi import FastAPI
from PIL import Image
from pydantic import BaseModel
from sqlalchemy import func, select

from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary
from heimdall.adapters.demo_geolocate.adapter import DemoGeolocate
from heimdall.adapters.demo_geolocate.script import RoundScript
from heimdall.adapters.media_crop import ADAPTER as MEDIA_CROP
from heimdall.adapters.registry import Registry
from heimdall.api.app import create_app
from heimdall.api.state import AppState
from heimdall.audit.models import AuditLog
from heimdall.auth.service import create_operator
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.models import EvidenceItem
from heimdall.geoint import registry as skill_registry
from heimdall.geoint.models import Investigation
from heimdall.geoint.types import ToolRequest, tool_results
from heimdall.jobs.agent import ROUND_RECIPE, TOOL_RECIPE, AgentRuntime, load_jobs
from heimdall.jobs.models import AdapterRun, Job
from heimdall.jobs.runner import Deps
from tests.integration.helpers import InlineEnqueuer
from tests.integration.test_api import PASSWORD, Api
from tests.integration.test_geoint import case_with_image
from tests.unit.test_geoint_registry import make_skill

WARSAW = {"type": "Point", "coordinates": [21.0122, 52.2297]}
CROP = {"image_sha256": "$subject", "x": 0, "y": 0, "width": 32, "height": 32}
CROP_2 = {**CROP, "x": 8}
TOO_BIG = {**CROP, "width": 4000}  # passes the input model, fails in the run


def picture() -> bytes:
    """64x48 with no two crops alike, so every crop is its own evidence item."""
    img = Image.new("RGB", (64, 48))
    img.putdata([((x * 4) % 256, (y * 5) % 256, (x * y) % 256) for y in range(48) for x in range(64)])
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    return buf.getvalue()


class FakeSearchInput(BaseModel):
    image_sha256: str
    delay_s: float = 0


class FakeReverseSearch(Adapter):
    """Stands in for a reverse image search: in the tool list as `revimg_*`, not an auto tool."""

    meta = AdapterMeta(
        name="revimg_fake",
        version="1.0.0",
        kind="api",
        title="Fake reverse image search",
        source_key="revimg_fake",
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )
    Input = FakeSearchInput
    Result = FakeSearchInput

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        deadline = time.monotonic() + inp.delay_s
        while time.monotonic() < deadline and not ctx.cancelled.is_set():
            await asyncio.sleep(0.05)
        ref = await ctx.capture(f"hits for {inp.image_sha256}".encode(), mime="text/plain")
        await ctx.result(inp)
        return RunSummary(message=f"1 hit, captured {ref.sha256[:8]}", results=1, evidence=1)


class SlowInput(BaseModel):
    seconds: float = 30


class SlowTool(Adapter):
    """A local tool that takes a while (named as a tool of the list, so the agent may call it)."""

    meta = AdapterMeta(
        name="geo_tiles",
        version="1.0.0",
        kind="tool",
        title="Slow local tool",
        source_key="slow",
        rate_limit={"concurrency": 4},  # type: ignore[arg-type]
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )
    Input = SlowInput
    Result = SlowInput

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        deadline = time.monotonic() + inp.seconds
        while time.monotonic() < deadline and not ctx.cancelled.is_set():
            await asyncio.sleep(0.05)
        return RunSummary(message="slept")


class BusyTool(Adapter):
    """A local tool that keeps capturing evidence until it is cancelled (stands in for `geo_terrain`)."""

    meta = AdapterMeta(
        name="geo_terrain",
        version="1.0.0",
        kind="tool",
        title="Busy local tool",
        source_key="busy",
        rate_limit={"concurrency": 4},  # type: ignore[arg-type]
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )
    Input = SlowInput
    Result = SlowInput

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        deadline = time.monotonic() + inp.seconds
        n = 0
        while time.monotonic() < deadline and not ctx.cancelled.is_set():
            n += 1
            await ctx.capture(f"frame {n} of {ctx.run_id}".encode(), mime="text/plain")
        return RunSummary(message=f"captured {n}", evidence=n)


class SkillsInput(BaseModel):
    scene: str = "road"


class SkillsSeen(BaseModel):
    catalogue: str
    picked: list[str]
    body: str
    table: str


class SkillReader(Adapter):
    """Reads the skill pack the way `ai_geolocate` will (MG.7b): catalogue, selection, body, table."""

    meta = AdapterMeta(
        name="test_skill_reader",
        version="1.0.0",
        kind="ai",
        title="Reads the skills",
        source_key="llm",
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )
    Input = SkillsInput
    Result = SkillsSeen

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        picked = [c.skill.id for c in await ctx.skills.select([inp.scene])]
        seen = SkillsSeen(
            catalogue=await ctx.skills.catalogue_text(),
            picked=picked,
            body=await ctx.skills.render(picked[0]),
            table=await ctx.skills.reference(picked[0], "table.json"),
        )
        await ctx.result(seen)
        return RunSummary(message=f"{len(picked)} skills", results=1)


class NotAnAgent(SkillReader):
    """The same, but not an `ai` adapter: it gets no skills."""

    meta = AdapterMeta(
        name="test_skill_thief",
        version="1.0.0",
        kind="tool",
        title="Wants the skills",
        source_key="thief",
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )


def tool(name: str, input: dict[str, Any], reason: str = "") -> ToolRequest:
    return ToolRequest(tool=name, input=input, reason=reason)


class World:
    """One API with the scripted agent as the agent adapter, and what the tests ask it."""

    def __init__(self, api: Api, deps: Deps, db: Database) -> None:
        self.api = api
        self.deps = deps
        self.db = db
        self.agent: AgentRuntime = deps.agent

    async def open(self, mode: str = "autopilot", noisy: bool = True, **budget: int) -> tuple[str, str, str]:
        cid, sha = await case_with_image(self.api, data=picture())
        if noisy:
            assert (
                await self.api.patch(f"/api/cases/{cid}", json={"noisy_actions": True})
            ).status_code == 200
        body: dict[str, Any] = {"subject_sha256": sha, "mode": mode}
        if budget:
            body["budget"] = {"max_rounds": 8, "max_tool_calls": 30, "max_input_tokens": 400_000, **budget}
        r = await self.api.post(f"/api/cases/{cid}/geoint/investigations", json=body)
        assert r.status_code == 201, r.text
        return cid, sha, r.json()["id"]

    async def act(self, inv: str, action: str, expect: int = 200) -> dict[str, Any]:
        r = await self.api.post(f"/api/geoint/investigations/{inv}/{action}")
        assert r.status_code == expect, r.text
        return r.json()

    async def state(self, inv: str) -> dict[str, Any]:
        r = await self.api.client.get(f"/api/geoint/investigations/{inv}?max_steps=1000")
        assert r.status_code == 200, r.text
        return r.json()

    async def settle(self, inv: str, reason: str | None = None, timeout: float = 20) -> dict[str, Any]:
        """Wait until the investigation waits for the operator (for `reason`, when given)."""
        deadline = time.monotonic() + timeout
        last: dict[str, Any] = {}
        while time.monotonic() < deadline:
            last = await self.state(inv)
            i = last["investigation"]
            wait = i["agent"]["wait"]
            if i["status"] == "waiting" and wait and (reason is None or wait["reason"] == reason):
                return last
            await asyncio.sleep(0.05)
        i = last["investigation"]
        raise AssertionError(f"not waiting for {reason}: status {i['status']}, agent {i['agent']}")

    async def jobs(self, inv: str) -> Sequence[Job]:
        async with self.db.session() as s:
            return await load_jobs(s, inv)

    async def rounds(self, inv: str) -> list[int]:
        return [j.input["round"] for j in await self.jobs(inv) if j.recipe == ROUND_RECIPE]


def results_of(state: dict[str, Any]) -> list[dict[str, Any]]:
    return [st["payload"] for st in state["steps"] if st["kind"] == "tool_result"]


def events_of(state: dict[str, Any], kind: str = "runtime") -> list[dict[str, Any]]:
    return [st["payload"] for st in state["steps"] if st["kind"] == kind]


@pytest.fixture
async def make_world(
    settings: Settings, db: Database, redis: Any, monkeypatch: pytest.MonkeyPatch
) -> AsyncIterator[Any]:
    """`await make_world(script)`: the API with a `demo_geolocate` that plays `script`."""
    monkeypatch.setenv("HEIMDALL_GEOINT__AGENT_ADAPTER", "demo_geolocate")
    settings = Settings()
    async with db.session() as s, s.begin():
        new = await create_operator(s, username="operator", password=PASSWORD)
    enqueuer = InlineEnqueuer()
    stack: list[Any] = []

    async def make(script: Sequence[RoundScript], extra: Sequence[Adapter] = ()) -> World:
        adapters = [DemoGeolocate(script), MEDIA_CROP, FakeReverseSearch(), SlowTool(), *extra]
        registry = Registry(adapters, environ={})
        app: FastAPI = create_app(settings, registry=registry, enqueuer=enqueuer)
        lifespan = app.router.lifespan_context(app)
        await lifespan.__aenter__()
        stack.append(lifespan)
        state: AppState = app.state.heimdall
        enqueuer.deps = Deps(state.db, state.redis, state.store, state.registry, settings, enqueuer)
        transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
        client = httpx.AsyncClient(transport=transport, base_url="http://testserver")
        stack.append(client)
        api = Api(client, new.totp_secret)
        assert (await api.login()).status_code == 200
        return World(api, enqueuer.deps, db)

    yield make
    await enqueuer.drain()
    for item in reversed(stack):
        await (item.aclose() if isinstance(item, httpx.AsyncClient) else item.__aexit__(None, None, None))


THREE_ROUNDS = [
    RoundScript(note="look closer", tools=[tool("media_crop", CROP, "zoom on the sign")], input_tokens=1000),
    RoundScript(
        note="read the crop",
        clues=[{"type": "text", "summary": "a street name", "confidence": 0.7}],  # type: ignore[list-item]
        candidates=[{"geom": WARSAW, "radius_m": 500, "label": "Warsaw", "supports": ["$clues"]}],  # type: ignore[list-item]
        tools=[
            tool("media_crop", {"image_sha256": "$last_evidence", "x": 8, "y": 8, "width": 16, "height": 16})
        ],
        input_tokens=2000,
    ),
    RoundScript(note="that is all", done="a shortlist of one", input_tokens=500),
]


async def test_geo011_three_rounds_on_autopilot_with_tool_calls_as_jobs_with_evidence(
    make_world: Any,
) -> None:
    w: World = await make_world(THREE_ROUNDS)
    cid, sha, inv = await w.open()
    started = await w.act(inv, "run")
    assert started["status"] == "running" and started["agent"]["round"] == 1
    assert started["agent"]["round_job_id"]

    state = await w.settle(inv, "done")
    i = state["investigation"]
    assert i["agent"]["wait"]["detail"] == "a shortlist of one"
    assert i["agent"]["phase"] == "idle" and i["agent"]["calls"] == []
    assert i["used"] == {"rounds": 3, "tool_calls": 2, "input_tokens": 3500, "output_tokens": 0}

    jobs = await w.jobs(inv)
    assert [(j.recipe, j.status) for j in jobs] == [
        (ROUND_RECIPE, "succeeded"),
        (TOOL_RECIPE, "succeeded"),
        (ROUND_RECIPE, "succeeded"),
        (TOOL_RECIPE, "succeeded"),
        (ROUND_RECIPE, "succeeded"),
    ]
    assert [j.input.get("round") for j in jobs if j.recipe == ROUND_RECIPE] == [1, 2, 3]
    # Tool calls are ordinary jobs: listed with the case's jobs, one run of the tool's adapter each.
    listed = (await w.api.client.get(f"/api/cases/{cid}/jobs")).json()["items"]
    tools = [j for j in listed if j["recipe"] == TOOL_RECIPE]
    assert len(tools) == 2 and {j["investigation_id"] for j in tools} == {inv}
    assert all([r["adapter"] for r in j["runs"]] == ["media_crop"] for j in tools)

    # ... with evidence: each crop is a derived item, and the second was cut from the first.
    results = results_of(state)
    assert [(r["call_id"], r["status"], r["tool"]) for r in results] == [
        ("1.1", "succeeded", "media_crop"),
        ("2.1", "succeeded", "media_crop"),
    ]
    first, second = (r["evidence"][0]["sha256"] for r in results)
    async with w.db.session() as s:
        crop1 = await s.get(EvidenceItem, (first, cid))
        crop2 = await s.get(EvidenceItem, (second, cid))
    assert crop1 is not None and crop1.derived_from_sha256 == sha and crop1.adapter == "media_crop"
    assert crop2 is not None and crop2.derived_from_sha256 == first
    assert results[0]["results"][0]["kind"] == "Crop" and results[0]["results_total"] == 1
    assert results[0]["job_id"] == tools[-1]["id"] and results[0]["run_id"]

    # The trail in order: each round sees the results of the one before. The solver adds its own
    # step whenever a round's findings change the ranking (GEO-012); those aren't the runtime's.
    kinds = [st["kind"] for st in state["steps"] if st["kind"] != "solver"]
    assert kinds == [
        "operator",  # open
        "operator",  # agent.start
        "triage",
        "tool_call",
        "tool_result",
        "round",
        "tool_call",
        "tool_result",
        "round",
        "runtime",  # waiting: done
    ]
    rounds = [st["payload"] for st in state["steps"] if st["kind"] in ("triage", "round")]
    assert [r["tool_results"] for r in rounds] == [
        [],
        [{"call_id": "1.1", "tool": "media_crop", "status": "succeeded"}],
        [{"call_id": "2.1", "tool": "media_crop", "status": "succeeded"}],
    ]
    assert rounds[0]["tools_on_offer"] == ["geo_tiles", "media_crop", "revimg_fake"]
    call = next(st for st in state["steps"] if st["kind"] == "tool_call")
    assert call["job_id"] == tools[-1]["id"] and call["payload"]["reason"] == "zoom on the sign"
    assert len(state["clues"]) == 1 and state["candidates"][0]["supports"] == [state["clues"][0]["id"]]

    async with w.db.session() as s:
        actions = (
            await s.scalars(select(AuditLog.action).where(AuditLog.case_id == cid).order_by(AuditLog.id))
        ).all()
    assert "geoint.agent.start" in actions and actions.count("job.create") == 5


async def test_geo011_step_mode_waits_after_each_round_and_next_runs_one(make_world: Any) -> None:
    w: World = await make_world(THREE_ROUNDS)
    _cid, _sha, inv = await w.open(mode="step")
    await w.act(inv, "run")
    state = await w.settle(inv, "step")
    assert await w.rounds(inv) == [1] and len(results_of(state)) == 1  # the round's tool ran first
    await w.act(inv, "next")
    await w.settle(inv, "step")
    assert await w.rounds(inv) == [1, 2]
    # Switching to autopilot starts nothing by itself; Resume then runs on to the end.
    assert (
        await w.api.patch(f"/api/geoint/investigations/{inv}", json={"mode": "autopilot"})
    ).status_code == 200
    await asyncio.sleep(0.3)
    assert await w.rounds(inv) == [1, 2]
    await w.act(inv, "resume")
    await w.settle(inv, "done")
    assert await w.rounds(inv) == [1, 2, 3]
    # "Next round" on autopilot still runs just one.
    await w.act(inv, "next")
    state = await w.settle(inv, "done")  # round 4: the script has nothing more
    assert await w.rounds(inv) == [1, 2, 3, 4]


async def test_geo011_stops_at_the_round_budget(make_world: Any) -> None:
    endless = [RoundScript(note=f"round {n}") for n in range(1, 9)]
    w: World = await make_world(endless)
    _cid, _sha, inv = await w.open(max_rounds=2)
    await w.act(inv, "run")
    state = await w.settle(inv, "budget.rounds")
    assert await w.rounds(inv) == [1, 2] and state["investigation"]["used"]["rounds"] == 2
    assert state["investigation"]["agent"]["wait"]["detail"] == "2 of 2 rounds used"
    # Nothing goes on until the operator raises the budget.
    r = await w.api.post(f"/api/geoint/investigations/{inv}/resume")
    assert r.status_code == 409 and "raise the budget" in r.json()["detail"]
    assert (await w.api.post(f"/api/geoint/investigations/{inv}/next")).status_code == 409
    budget = {"max_rounds": 3, "max_tool_calls": 30, "max_input_tokens": 400_000}
    assert (
        await w.api.patch(f"/api/geoint/investigations/{inv}", json={"budget": budget})
    ).status_code == 200
    await w.act(inv, "resume")
    await w.settle(inv, "budget.rounds")
    assert await w.rounds(inv) == [1, 2, 3]


async def test_geo011_stops_at_the_tool_call_budget(make_world: Any) -> None:
    script = [
        RoundScript(
            tools=[tool("media_crop", CROP), tool("media_crop", CROP_2), tool("media_crop", {**CROP, "y": 4})]
        ),
        RoundScript(note="never reached on autopilot"),
    ]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open(max_tool_calls=2)
    await w.act(inv, "run")
    state = await w.settle(inv, "budget.tool_calls")
    results = results_of(state)
    assert sorted((r["call_id"], r["status"]) for r in results) == [
        ("1.1", "succeeded"),
        ("1.2", "succeeded"),
        ("1.3", "refused"),
    ]
    refused = next(r for r in results if r["status"] == "refused")
    assert "tool-call budget is used up" in refused["detail"] and refused["job_id"] is None
    assert state["investigation"]["used"]["tool_calls"] == 2
    assert len([j for j in await w.jobs(inv) if j.recipe == TOOL_RECIPE]) == 2
    assert await w.rounds(inv) == [1]
    box = (await w.api.client.get(f"/api/geoint/investigations/{inv}/tools")).json()
    assert box["tool_calls_left"] == 0 and box["rounds_left"] == 7


async def test_geo011_stops_at_the_token_budget(make_world: Any) -> None:
    script = [RoundScript(input_tokens=1500), RoundScript(input_tokens=1500), RoundScript()]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open(max_input_tokens=2000)
    await w.act(inv, "run")
    state = await w.settle(inv, "budget.input_tokens")
    assert await w.rounds(inv) == [1, 2]  # checked before each round: the second started under the limit
    assert state["investigation"]["used"]["input_tokens"] == 3000


OUTSIDE = [
    RoundScript(
        tools=[tool("media_crop", CROP), tool("revimg_fake", {"image_sha256": "$subject"}, "find copies")]
    ),
    RoundScript(tools=[tool("revimg_fake", {"image_sha256": "$last_evidence"})]),
    RoundScript(tools=[tool("revimg_fake", {"image_sha256": "$subject", "delay_s": 0.01})]),
    RoundScript(done="enough"),
]


async def test_geo014_waits_at_the_first_outside_tool_runs_freely_once_allowed_and_stops_after_withdrawal(
    make_world: Any,
) -> None:
    w: World = await make_world(OUTSIDE)
    cid, _sha, inv = await w.open(mode="step")
    box = (await w.api.client.get(f"/api/geoint/investigations/{inv}/tools")).json()
    assert {t["tool"]: t["approval"] for t in box["tools"]} == {
        "geo_tiles": "auto",
        "media_crop": "auto",
        "revimg_fake": "needed",
    }
    assert box["tools"][1]["input_schema"]["required"] == ["image_sha256", "x", "y", "width", "height"]

    await w.act(inv, "run")
    state = await w.settle(inv, "outside_tools")
    agent = state["investigation"]["agent"]
    assert agent["wait"]["tools"] == ["revimg_fake"] and agent["outside_tools"] == "ask"
    # The local tool of the same round ran; the outside one is held, with no job.
    assert [(r["call_id"], r["status"]) for r in results_of(state)] == [("1.1", "succeeded")]
    assert [(c["id"], c["state"], c["outside"], c["job_id"]) for c in agent["calls"]] == [
        ("1.2", "held", True, None)
    ]
    waiting = events_of(state)[-1]
    assert waiting["reason"] == "outside_tools" and waiting["calls"][0]["reason"] == "find copies"
    assert [j.recipe for j in await w.jobs(inv)] == [ROUND_RECIPE, TOOL_RECIPE]

    allowed = await w.act(inv, "outside-tools/allow")
    assert allowed["agent"]["outside_tools"] == "allowed" and allowed["agent"]["outside_tools_allowed_at"]
    state = await w.settle(inv, "step")
    assert [(r["call_id"], r["status"]) for r in results_of(state)] == [
        ("1.1", "succeeded"),
        ("1.2", "succeeded"),
    ]
    step = next(p for p in events_of(state, "operator") if p["action"] == "outside_tools.allow")
    assert step["tools"] == ["revimg_fake"] and step["held"] == ["1.2"]
    assert (await w.api.post(f"/api/geoint/investigations/{inv}/outside-tools/allow")).status_code == 409
    box = (await w.api.client.get(f"/api/geoint/investigations/{inv}/tools")).json()
    assert {t["tool"]: t["approval"] for t in box["tools"]}["revimg_fake"] == "allowed"

    # Round 2 asks again: no waiting this time.
    await w.act(inv, "next")
    state = await w.settle(inv, "step")
    assert results_of(state)[-1]["call_id"] == "2.1" and results_of(state)[-1]["status"] == "succeeded"
    assert results_of(state)[-1]["evidence"][0]["mime"] == "text/plain"

    # Withdrawn: round 3's outside call waits again.
    withdrawn = await w.act(inv, "outside-tools/withdraw")
    assert (
        withdrawn["agent"]["outside_tools"] == "ask"
        and withdrawn["agent"]["outside_tools_allowed_at"] is None
    )
    assert (await w.api.post(f"/api/geoint/investigations/{inv}/outside-tools/withdraw")).status_code == 409
    await w.act(inv, "next")
    state = await w.settle(inv, "outside_tools")
    assert [c["id"] for c in state["investigation"]["agent"]["calls"]] == ["3.1"]

    # Going on without them: the held call comes back refused, and outside tools are no longer offered.
    resumed = await w.act(inv, "resume")
    assert resumed["agent"]["outside_tools"] == "declined"
    state = await w.settle(inv, "step")
    last = results_of(state)[-1]
    assert (last["call_id"], last["status"]) == ("3.1", "refused") and "not allowed" in last["detail"]
    box = (await w.api.client.get(f"/api/geoint/investigations/{inv}/tools")).json()
    assert [t["tool"] for t in box["tools"]] == ["geo_tiles", "media_crop"]

    async with w.db.session() as s:
        actions = (
            await s.scalars(select(AuditLog.action).where(AuditLog.case_id == cid).order_by(AuditLog.id))
        ).all()
    assert "geoint.outside_tools.allow" in actions and "geoint.outside_tools.withdraw" in actions


async def test_geo014_withdrawal_cancels_outside_jobs_in_flight(make_world: Any) -> None:
    script = [
        RoundScript(tools=[tool("revimg_fake", {"image_sha256": "$subject", "delay_s": 30})]),
        RoundScript(),
    ]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open(mode="step")
    await w.act(inv, "outside-tools/allow")  # allowed before anything asks
    await w.act(inv, "run")
    job = await _wait_for_job(w, inv, TOOL_RECIPE, "running")
    t0 = time.monotonic()
    await w.act(inv, "outside-tools/withdraw")
    state = await w.settle(inv, "step")
    assert results_of(state)[-1]["status"] == "cancelled" and "withdrew" in results_of(state)[-1]["detail"]
    await _wait_for_job(w, inv, TOOL_RECIPE, "cancelled", job_id=job.id)
    assert time.monotonic() - t0 < 10


async def test_geo014_outside_tools_are_not_offered_when_noisy_actions_are_off(make_world: Any) -> None:
    w: World = await make_world(OUTSIDE)
    _cid, _sha, inv = await w.open(mode="step", noisy=False)
    box = (await w.api.client.get(f"/api/geoint/investigations/{inv}/tools")).json()
    assert [t["tool"] for t in box["tools"]] == ["geo_tiles", "media_crop"]
    r = await w.api.post(f"/api/geoint/investigations/{inv}/outside-tools/allow")
    assert r.status_code == 409 and "noisy actions are off" in r.json()["detail"]
    # Asked for anyway: refused at once, no waiting, no job.
    await w.act(inv, "run")
    state = await w.settle(inv, "step")
    by_id = {r["call_id"]: r for r in results_of(state)}
    assert {k: v["status"] for k, v in by_id.items()} == {"1.1": "succeeded", "1.2": "refused"}
    assert "noisy actions are off" in by_id["1.2"]["detail"] and by_id["1.2"]["job_id"] is None
    assert [j.recipe for j in await w.jobs(inv)] == [ROUND_RECIPE, TOOL_RECIPE]


async def test_geo014_only_installed_tools_in_the_tool_list_run_and_failures_reach_the_next_round(
    make_world: Any,
) -> None:
    script = [
        RoundScript(
            tools=[
                tool("media_crop", TOO_BIG),  # a real job that fails
                tool("geo_prior", {"image_sha256": "$subject"}),  # in the tool list, not installed
                tool("demo_geolocate", {"investigation_id": "x", "round": 1}),  # installed, not a tool
                tool("media_crop", {"image_sha256": "$subject"}),  # input the adapter rejects
                tool("media_crop", CROP),
                tool("media_crop", CROP),  # the same call twice: once
            ]
        ),
        RoundScript(done="seen"),
    ]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open()
    await w.act(inv, "run")
    state = await w.settle(inv, "done")
    by_id = {r["call_id"]: r for r in results_of(state)}
    assert {k: v["status"] for k, v in by_id.items()} == {
        "1.1": "failed",
        "1.2": "refused",
        "1.3": "refused",
        "1.4": "refused",
        "1.5": "succeeded",
    }
    failed = by_id["1.1"]
    assert failed["error_class"] == "InvalidInput" and "doesn't fit" in failed["detail"] and failed["job_id"]
    assert by_id["1.2"]["detail"] == "geo_prior is not a tool on offer"
    assert by_id["1.3"]["detail"] == "demo_geolocate is not a tool on offer"
    assert by_id["1.4"]["detail"].startswith("input rejected by media_crop: x: Field required")
    # The next round got them all, the failure as a failed result (GEO-014).
    round2 = next(st["payload"] for st in state["steps"] if st["kind"] == "round")
    assert {r["call_id"]: r["status"] for r in round2["tool_results"]} == {
        k: v["status"] for k, v in by_id.items()
    }
    assert state["investigation"]["used"]["tool_calls"] == 2  # only calls that became jobs count
    statuses = sorted(j.status for j in await w.jobs(inv) if j.recipe == TOOL_RECIPE)
    assert statuses == ["failed", "succeeded"]


async def test_geo011_a_failed_round_waits_for_the_operator(make_world: Any) -> None:
    script = [RoundScript(fail="the model's reply made no sense"), RoundScript(done="recovered")]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open()
    await w.act(inv, "run")
    state = await w.settle(inv, "round_failed")
    assert state["investigation"]["agent"]["wait"]["detail"] == "the model's reply made no sense"
    failed = next(p for p in events_of(state) if p["event"] == "round_failed")
    assert failed["error_class"] == "ParseError" and failed["round"] == 1
    assert await w.rounds(inv) == [1]  # autopilot doesn't retry on its own
    await w.act(inv, "resume")
    await w.settle(inv, "done")
    assert await w.rounds(inv) == [1, 2]


async def _wait_for_job(
    w: World, inv: str, recipe: str, status: str, *, job_id: str | None = None, timeout: float = 10
) -> Job:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for job in await w.jobs(inv):
            if job.recipe == recipe and job.status == status and job_id in (None, job.id):
                return job
        await asyncio.sleep(0.05)
    raise AssertionError(
        f"no {recipe} job became {status}: {[(j.recipe, j.status) for j in await w.jobs(inv)]}"
    )


async def test_geo011_cancel_stops_rounds_and_tool_jobs_within_10s(make_world: Any) -> None:
    script = [
        RoundScript(tools=[tool("geo_tiles", {"seconds": 60}), tool("geo_tiles", {"seconds": 61})]),
        RoundScript(wait_s=60),
    ]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open()
    assert (await w.api.post(f"/api/geoint/investigations/{inv}/cancel")).status_code == 409  # not running
    await w.act(inv, "run")
    await _wait_for_job(w, inv, TOOL_RECIPE, "running")
    t0 = time.monotonic()
    cancelled = await w.act(inv, "cancel")
    assert cancelled["status"] == "open" and cancelled["agent"]["phase"] == "idle"
    assert cancelled["agent"]["calls"] == [] and cancelled["agent"]["wait"] is None
    deadline = t0 + 10
    while time.monotonic() < deadline:
        if all(j.status in ("cancelled", "succeeded") for j in await w.jobs(inv)):
            break
        await asyncio.sleep(0.05)
    assert time.monotonic() - t0 < 10
    jobs = await w.jobs(inv)
    assert [(j.recipe, j.status) for j in jobs] == [
        (ROUND_RECIPE, "succeeded"),
        (TOOL_RECIPE, "cancelled"),
        (TOOL_RECIPE, "cancelled"),
    ]
    await asyncio.sleep(0.5)  # the cancelled jobs' ends reach the runtime: nothing more starts
    state = await w.state(inv)
    assert state["investigation"]["status"] == "open" and await w.rounds(inv) == [1]
    assert [(r["call_id"], r["status"]) for r in results_of(state)] == [
        ("1.1", "cancelled"),
        ("1.2", "cancelled"),
    ]
    step = next(p for p in events_of(state, "operator") if p["action"] == "agent.cancel")
    assert sorted(step["jobs"]) == sorted(j.id for j in jobs if j.recipe == TOOL_RECIPE)

    # Run again: a round in flight is cancelled the same way.
    await w.act(inv, "run")
    await _wait_for_job(w, inv, ROUND_RECIPE, "running")
    t0 = time.monotonic()
    await w.act(inv, "cancel")
    job = await _wait_for_job(w, inv, ROUND_RECIPE, "cancelled")
    assert time.monotonic() - t0 < 10 and job.input["round"] == 2
    await asyncio.sleep(0.5)
    state = await w.state(inv)
    assert state["investigation"]["status"] == "open" and await w.rounds(inv) == [1, 2]


async def test_geo011_stopping_jobs_that_are_writing_evidence_does_not_deadlock(make_world: Any) -> None:
    # A run that captures holds the audit lock while it adds its event, which refers to its job. The
    # runtime locks the job before the audit lock; the two must not wait on each other (ADR-0033).
    busy = [tool("geo_terrain", {"seconds": 60}), tool("geo_terrain", {"seconds": 61})]
    w: World = await make_world([RoundScript(tools=busy)] * 3, extra=[BusyTool()])
    _cid, _sha, inv = await w.open()
    for n in (1, 2, 3):
        await w.act(inv, "run")
        await _wait_for_job(w, inv, TOOL_RECIPE, "running")
        await asyncio.sleep(0.3)
        await w.act(inv, "cancel")
        state = await w.state(inv)
        mine = [r for r in results_of(state) if r["round"] == n]
        assert [r["status"] for r in mine] == ["cancelled", "cancelled"]
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline and any(
        j.status != "cancelled" for j in await w.jobs(inv) if j.recipe == TOOL_RECIPE
    ):
        await asyncio.sleep(0.05)
    async with w.db.session() as s:
        runs = (
            await s.scalars(
                select(AdapterRun)
                .join(Job, Job.id == AdapterRun.job_id)
                .where(Job.investigation_id == inv, Job.recipe == TOOL_RECIPE)
            )
        ).all()
    assert len(runs) == 6
    assert {r.status for r in runs} == {"cancelled"}, [(r.adapter, r.status, r.error_message) for r in runs]


async def test_geo011_pause_lets_jobs_finish_and_starts_nothing_until_resumed(make_world: Any) -> None:
    script = [
        RoundScript(wait_s=0.6, tools=[tool("media_crop", CROP)]),
        RoundScript(tools=[tool("media_crop", CROP_2)]),
        RoundScript(done="end"),
    ]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open()
    assert (await w.api.post(f"/api/geoint/investigations/{inv}/pause")).status_code == 409  # not running
    await w.act(inv, "run")
    await _wait_for_job(w, inv, ROUND_RECIPE, "running")
    paused = await w.act(inv, "pause")
    assert paused["agent"]["paused"] is True and paused["status"] == "running"  # the round finishes
    state = await w.settle(inv, "paused")
    agent = state["investigation"]["agent"]
    assert [(c["id"], c["state"]) for c in agent["calls"]] == [("1.1", "requested")]  # asked for, not started
    assert [j.recipe for j in await w.jobs(inv)] == [ROUND_RECIPE]
    assert (await w.api.post(f"/api/geoint/investigations/{inv}/pause")).status_code == 409
    await w.act(inv, "resume")
    await w.settle(inv, "done")
    assert await w.rounds(inv) == [1, 2, 3]
    assert [r["status"] for r in results_of(await w.state(inv))] == ["succeeded", "succeeded"]


async def test_geo011_no_round_runs_twice_when_jobs_finish_together_or_advance_repeats(
    make_world: Any,
) -> None:
    script = [
        RoundScript(tools=[tool("media_crop", {**CROP, "x": n}) for n in range(6)]),
        RoundScript(tools=[tool("media_crop", {**CROP, "y": n}) for n in range(6)]),
        RoundScript(done="end"),
    ]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open()
    await w.act(inv, "run")

    async def hammer() -> None:  # what a second worker, a sweep and a retried hook would do
        while (await w.state(inv))["investigation"]["status"] == "running":
            await asyncio.gather(*(w.agent.advance(inv) for _ in range(4)), w.agent.sweep())

    hammering = asyncio.create_task(hammer())
    state = await w.settle(inv, "done")
    await hammering
    await asyncio.gather(*(w.agent.advance(inv) for _ in range(5)))  # and after it stopped
    assert await w.rounds(inv) == [1, 2, 3]
    jobs = await w.jobs(inv)
    assert len([j for j in jobs if j.recipe == TOOL_RECIPE]) == 12 and len(jobs) == 15
    state = await w.state(inv)
    ids = [r["call_id"] for r in results_of(state)]
    assert sorted(ids) == sorted(
        [f"1.{n}" for n in range(1, 7)] + [f"2.{n}" for n in range(1, 7)]
    )  # each once
    assert state["investigation"]["used"] == {
        "rounds": 3,
        "tool_calls": 12,
        "input_tokens": 0,
        "output_tokens": 0,
    }
    assert [st["seq"] for st in state["steps"]] == list(range(1, len(state["steps"]) + 1))  # gapless
    async with w.db.session() as s:
        runs = await s.scalar(
            select(func.count()).select_from(AdapterRun).join(Job).where(Job.investigation_id == inv)
        )
    assert runs == 15


async def test_geo011_the_sweep_picks_up_a_job_that_ended_unseen(
    make_world: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A worker that dies between a run's end and the runtime's next step leaves the investigation
    `running` with nothing in flight; the sweep moves it along (ADR-0033)."""
    w: World = await make_world(THREE_ROUNDS)
    _cid, _sha, inv = await w.open()
    real = AgentRuntime.advance
    lost: list[str] = []

    async def crash(self: AgentRuntime, investigation_id: str) -> None:
        lost.append(investigation_id)
        raise RuntimeError("worker died")

    monkeypatch.setattr(AgentRuntime, "advance", crash)
    await w.act(inv, "run")
    await _wait_for_job(w, inv, ROUND_RECIPE, "succeeded")
    await asyncio.sleep(0.2)
    state = await w.state(inv)
    assert lost == [inv] and state["investigation"]["status"] == "running" and await w.rounds(inv) == [1]
    monkeypatch.setattr(AgentRuntime, "advance", real)
    assert await w.agent.sweep() == 1
    await w.settle(inv, "done")
    assert await w.rounds(inv) == [1, 2, 3]


async def test_geo011_the_sweep_stops_an_agent_whose_investigation_was_closed_unseen(make_world: Any) -> None:
    w: World = await make_world([RoundScript(tools=[tool("geo_tiles", {"seconds": 60})])])
    _cid, _sha, inv = await w.open()
    await w.act(inv, "run")
    job = await _wait_for_job(w, inv, TOOL_RECIPE, "running")
    async with w.db.session() as s, s.begin():  # closed, and nobody told the runtime
        row = await s.get(Investigation, inv)
        assert row is not None
        row.status = "closed"
    assert await w.agent.sweep() >= 1
    await _wait_for_job(w, inv, TOOL_RECIPE, "cancelled", job_id=job.id)
    state = await w.state(inv)
    assert state["investigation"]["status"] == "closed" and state["investigation"]["agent"]["phase"] == "idle"
    assert events_of(state)[-1] == {"event": "stopped", "reason": "closed", "jobs": [job.id]}


async def test_geo011_only_the_current_round_ends_a_round_and_runtime_owns_the_counters(
    make_world: Any,
) -> None:
    w: World = await make_world([RoundScript(done="one round")])
    cid, _sha, inv = await w.open()
    # A demo_geolocate job started by hand is not a round of the runtime: finish_round refuses it.
    r = await w.api.post(
        f"/api/cases/{cid}/jobs",
        json={"adapters": ["demo_geolocate"], "input": {"investigation_id": inv, "round": 1}},
    )
    assert r.status_code == 202, r.text
    deadline = time.monotonic() + 10
    job: dict[str, Any] = {}
    while time.monotonic() < deadline and job.get("status") not in ("failed", "succeeded"):
        job = (await w.api.client.get(f"/api/jobs/{r.json()['job_id']}")).json()
        await asyncio.sleep(0.05)
    assert job["status"] == "failed" and job["investigation_id"] is None
    assert "only the investigation's current round" in job["runs"][0]["error_message"]
    state = await w.state(inv)
    assert state["investigation"]["status"] == "open" and state["investigation"]["agent"]["round"] == 0


async def test_geo011_closing_or_confirming_stops_the_agent(make_world: Any) -> None:
    script = [RoundScript(tools=[tool("geo_tiles", {"seconds": 60})]), RoundScript()]
    w: World = await make_world(script)
    _cid, _sha, inv = await w.open()
    await w.act(inv, "run")
    job = await _wait_for_job(w, inv, TOOL_RECIPE, "running")
    r = await w.api.patch(f"/api/geoint/investigations/{inv}", json={"status": "closed"})
    assert r.status_code == 200 and r.json()["status"] == "closed" and r.json()["agent"]["phase"] == "idle"
    await _wait_for_job(w, inv, TOOL_RECIPE, "cancelled", job_id=job.id)
    state = await w.state(inv)
    assert events_of(state)[-1] == {"event": "stopped", "reason": "closed", "jobs": [job.id]}
    assert results_of(state)[-1]["status"] == "cancelled"
    for action in ("run", "next", "resume", "pause", "outside-tools/allow"):
        assert (await w.api.post(f"/api/geoint/investigations/{inv}/{action}")).status_code == 409
    await asyncio.sleep(0.3)
    assert await w.rounds(inv) == [1]

    # Confirming a candidate mid-run does the same.
    _cid, _sha, inv2 = await w.open()
    cand = (await w.api.post(f"/api/geoint/investigations/{inv2}/candidates", json={"geom": WARSAW})).json()
    await w.act(inv2, "run")
    job = await _wait_for_job(w, inv2, TOOL_RECIPE, "running")
    assert (await w.api.post(f"/api/geoint/candidates/{cand['id']}/confirm", json={})).status_code == 200
    await _wait_for_job(w, inv2, TOOL_RECIPE, "cancelled", job_id=job.id)
    state = await w.state(inv2)
    assert (
        state["investigation"]["status"] == "confirmed" and state["investigation"]["agent"]["phase"] == "idle"
    )
    assert (await w.api.post(f"/api/geoint/investigations/{inv2}/run")).status_code == 409


async def test_geo011_run_refuses_when_ai_is_off_or_the_agent_is_not_installed(
    make_world: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    w: World = await make_world(THREE_ROUNDS)
    cid, _sha, inv = await w.open()
    assert (await w.api.patch(f"/api/cases/{cid}", json={"llm_policy": "disabled"})).status_code == 200
    r = await w.api.post(f"/api/geoint/investigations/{inv}/run")
    assert r.status_code == 409 and "AI is off" in r.json()["detail"]
    assert (await w.api.patch(f"/api/cases/{cid}", json={"llm_policy": "hosted"})).status_code == 200
    monkeypatch.setattr(w.agent.settings.geoint, "agent_adapter", "ai_geolocate")  # not in this registry
    r = await w.api.post(f"/api/geoint/investigations/{inv}/run")
    assert r.status_code == 409 and "ai_geolocate can't run" in r.json()["detail"]
    state = await w.state(inv)
    assert state["investigation"]["status"] == "open" and await w.jobs(inv) == []
    assert tool_results([]) == []


async def _job_done(w: World, job_id: str, timeout: float = 10) -> dict[str, Any]:
    deadline = time.monotonic() + timeout
    job: dict[str, Any] = {}
    while time.monotonic() < deadline and job.get("status") not in ("failed", "succeeded"):
        job = (await w.api.client.get(f"/api/jobs/{job_id}")).json()
        await asyncio.sleep(0.05)
    return job


async def test_geo013_skills_reach_ai_adapters_through_the_run_context_and_no_others(
    make_world: Any, tmp_path: Path
) -> None:
    make_skill(tmp_path, "road-posts", scene_tags=("road",))  # a made-up skill in the pack's format
    make_skill(tmp_path, "coast-lines", scene_tags=("nature",))
    w: World = await make_world([], extra=[SkillReader(), NotAnAgent()])
    w.deps.skills = lambda: skill_registry.load(tmp_path, locks=False)
    cid, _sha, _inv = await w.open()

    r = await w.api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["test_skill_reader"], "input": {}})
    assert r.status_code == 202, r.text
    job = await _job_done(w, r.json()["job_id"])
    assert job["status"] == "succeeded", job["runs"]
    [result] = (await w.api.client.get(f"/api/jobs/{job['id']}/results")).json()
    seen = result["payload"]
    assert [line.split(":")[0] for line in seen["catalogue"].splitlines()] == [
        "- coast-lines@1.0.0",
        "- road-posts@1.0.0",
    ]
    assert seen["picked"] == ["road-posts"]
    assert seen["body"].startswith("## Skill road-posts@1.0.0") and "## Find it" in seen["body"]
    assert json.loads(seen["table"])["clue"] == "bollard"

    r = await w.api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["test_skill_thief"], "input": {}})
    assert r.status_code == 202, r.text
    job = await _job_done(w, r.json()["job_id"])
    assert job["status"] == "failed"
    assert job["runs"][0]["error_class"] == "NotConfigured"
    assert "only ai adapters get the geolocation skills" in job["runs"][0]["error_message"]
