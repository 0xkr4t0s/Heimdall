"""Geolocation investigations through the API, the job runner and PostGIS (08 §3 GEO; GEO-010, GEO-012).

The agent is a scripted `ai` adapter that writes through `ctx.read_geoint` / `ctx.geoint`; no model,
no network.
"""

from __future__ import annotations

import io
from collections.abc import AsyncIterator
from typing import Any

import httpx
import pytest
from fastapi import FastAPI
from PIL import Image
from pydantic import BaseModel
from sqlalchemy import func, select

from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary
from heimdall.adapters.registry import Registry
from heimdall.ai.policy import Providers
from heimdall.ai.testing import FakeProvider
from heimdall.api.app import create_app
from heimdall.api.state import AppState
from heimdall.audit.models import AuditLog
from heimdall.auth.service import create_operator
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.geoint.models import Step
from heimdall.geoint.types import CandidateIn, CandidateScore, ClueIn, Usage
from heimdall.jobs.runner import Deps
from tests.integration.helpers import InlineEnqueuer
from tests.integration.test_api import PASSWORD, Api
from tests.integration.test_jobs import wait_for

AI = {"provider": "fake", "model": "vision-test", "prompt": "geolocate_round.v1"}
WARSAW = {"type": "Point", "coordinates": [21.0122, 52.2297]}
SQUARE = {
    "type": "Polygon",
    "coordinates": [[[20.0, 52.0], [21.0, 52.0], [21.0, 53.0], [20.0, 53.0], [20.0, 52.0]]],
}


class AgentInput(BaseModel):
    investigation_id: str
    other_investigation_id: str | None = None


class ScriptedAgent(Adapter):
    """One round as MG.7's `ai_geolocate` will do it: read, propose, score, report."""

    meta = AdapterMeta(
        name="test_geolocate",
        version="1.0.0",
        kind="ai",
        title="Scripted geolocation round",
        source_key="llm",
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )
    Input = AgentInput
    Result = AgentInput

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        if inp.other_investigation_id:
            await ctx.read_geoint(inp.other_investigation_id)  # another case's: refused
        state = await ctx.read_geoint(inp.investigation_id)
        g = ctx.geoint
        await g.update(inp.investigation_id, status="running", skills=["driving-side@1.0.0"])
        [clue_id] = await g.add_clues(
            inp.investigation_id,
            [
                ClueIn(
                    type="driving_side",
                    value={"side": "right"},
                    summary=f"cars on the right ({len(state.clues)} clues before)",
                    bbox=[0.1, 0.5, 0.4, 0.9],
                    confidence=0.8,
                    constraints=[{"kind": "country_not_in", "value": ["gb", "ie"]}],  # type: ignore[list-item]
                    skill="driving-side@1.0.0",
                )
            ],
            ai=AI,
        )
        ids = await g.add_candidates(
            inp.investigation_id,
            [
                CandidateIn(geom=WARSAW, radius_m=500, label="Warsaw centre", supports=[clue_id]),  # type: ignore[arg-type]
                CandidateIn(geom=SQUARE, label="Masovia"),  # type: ignore[arg-type]
            ],
            ai=AI,
        )
        await g.score_candidates(
            inp.investigation_id,
            [
                CandidateScore(id=ids[0], rank=1, score=0.9, score_parts={"supports": 0.8, "model": 0.1}),
                CandidateScore(id=ids[1], eliminated_by=f"clue {clue_id}: country_not_in"),
            ],
        )
        await g.add_step(inp.investigation_id, "round", {"n": 1, "reasoning": "right-hand traffic"})
        await g.update(inp.investigation_id, status="waiting", used=Usage(rounds=1, input_tokens=1200))
        return RunSummary(message="round done")


@pytest.fixture
async def api(settings: Settings, db: Database, redis: Any) -> AsyncIterator[Api]:
    async with db.session() as s, s.begin():
        new = await create_operator(s, username="operator", password=PASSWORD)
    enqueuer = InlineEnqueuer()
    registry = Registry([ScriptedAgent()], environ={})
    app: FastAPI = create_app(settings, registry=registry, enqueuer=enqueuer)
    async with app.router.lifespan_context(app):
        state: AppState = app.state.heimdall
        enqueuer.deps = Deps(
            state.db,
            state.redis,
            state.store,
            state.registry,
            settings,
            enqueuer,
            providers=lambda: Providers(hosted=FakeProvider(model="vision-test"), local=None),
        )
        transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
        async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as client:
            a = Api(client, new.totp_secret)
            assert (await a.login()).status_code == 200
            a.deps = enqueuer.deps  # type: ignore[attr-defined]
            yield a
        await enqueuer.drain()


def png(color: tuple[int, int, int] = (40, 90, 160)) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (32, 24), color).save(buf, format="PNG")
    return buf.getvalue()


async def case_with_image(api: Api, name: str = "street.png", data: bytes | None = None) -> tuple[str, str]:
    cid = (await api.post("/api/cases", json={"title": "Where is this"})).json()["id"]
    r = await api.post(f"/api/cases/{cid}/evidence", files={"file": (name, data or png(), "image/png")})
    assert r.status_code == 201, r.text
    return cid, r.json()["sha256"]


async def open_investigation(api: Api, cid: str, sha: str, **body: Any) -> dict[str, Any]:
    r = await api.post(f"/api/cases/{cid}/geoint/investigations", json={"subject_sha256": sha, **body})
    assert r.status_code == 201, r.text
    return r.json()


async def run_agent(api: Api, cid: str, **inp: Any) -> str:
    r = await api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["test_geolocate"], "input": inp})
    assert r.status_code == 202, r.text
    job = await wait_for(api.deps, r.json()["job_id"], {"succeeded", "failed", "partial"})  # type: ignore[attr-defined]
    return job.status


async def test_geo010_open_investigation_with_default_budget_and_trail(api: Api, db: Database) -> None:
    cid, sha = await case_with_image(api)
    inv = await open_investigation(api, cid, sha)
    assert inv["subject_kind"] == "image" and inv["status"] == "open" and inv["mode"] == "step"
    assert inv["title"] == "street.png"
    assert inv["budget"] == {"max_rounds": 8, "max_tool_calls": 30, "max_input_tokens": 400000}
    assert inv["used"] == {"rounds": 0, "tool_calls": 0, "input_tokens": 0, "output_tokens": 0}

    listed = (await api.client.get(f"/api/cases/{cid}/geoint/investigations")).json()["items"]
    assert [i["id"] for i in listed] == [inv["id"]]
    by_subject = await api.client.get(
        f"/api/cases/{cid}/geoint/investigations", params={"subject_sha256": "0" * 64}
    )
    assert by_subject.json()["items"] == []

    state = (await api.client.get(f"/api/geoint/investigations/{inv['id']}")).json()
    assert state["clues"] == [] and state["candidates"] == [] and state["steps_total"] == 1
    assert state["steps"][0]["kind"] == "operator" and state["steps"][0]["payload"]["action"] == "open"
    async with db.session() as s:
        actions = (await s.scalars(select(AuditLog.action).where(AuditLog.case_id == cid))).all()
    assert "geoint.investigation.create" in actions


async def test_geo010_subject_must_be_live_image_or_video_of_the_case(api: Api) -> None:
    cid, sha = await case_with_image(api)
    other, _ = await case_with_image(api, data=png((1, 2, 3)))
    r = await api.post(f"/api/cases/{other}/geoint/investigations", json={"subject_sha256": sha})
    assert r.status_code == 422 and "not live evidence" in r.json()["detail"]
    text = await api.post(f"/api/cases/{cid}/evidence", files={"file": ("n.txt", b"hello", "text/plain")})
    r = await api.post(
        f"/api/cases/{cid}/geoint/investigations", json={"subject_sha256": text.json()["sha256"]}
    )
    assert r.status_code == 422 and "only images and videos" in r.json()["detail"]
    r = await api.post(
        f"/api/cases/{cid}/geoint/investigations", json={"subject_sha256": sha, "subject_kind": "video"}
    )
    assert r.status_code == 422
    r = await api.post(
        "/api/cases/01JNOSUCHCASE0000000000000/geoint/investigations", json={"subject_sha256": sha}
    )
    assert r.status_code == 404
    # An image can be opened as a keyframe.
    assert (await open_investigation(api, cid, sha, subject_kind="frame"))["subject_kind"] == "frame"


async def test_geo010_operator_clues_constraints_and_decisions(api: Api) -> None:
    cid, sha = await case_with_image(api)
    inv = await open_investigation(api, cid, sha)
    base = f"/api/geoint/investigations/{inv['id']}"
    clue = {
        "type": "text",
        "value": {"text": "ul. Marszałkowska"},
        "summary": "street sign",
        "bbox": [0.2, 0.1, 0.5, 0.2],
        "constraints": [
            {"kind": "country_in", "value": ["pl"]},
            {"kind": "within", "value": SQUARE},
            {"kind": "near_feature", "value": {"tags": {"highway": None, "name": "Marszałkowska"}}},
            {"kind": "time_range", "value": {"earliest": "2015-01-01T00:00:00Z"}},
        ],
    }
    r = await api.post(f"{base}/clues", json=clue)
    assert r.status_code == 201, r.text
    added = r.json()
    assert added["origin"] == "operator" and added["status"] == "accepted" and added["decided_at"]
    assert added["constraints"][0] == {"kind": "country_in", "value": ["PL"]}
    assert added["constraints"][2]["value"]["distance_m"] == 200.0

    # The closed vocabularies are enforced.
    for bad in (
        {**clue, "type": "vibes"},
        {**clue, "constraints": [{"kind": "country_in", "value": ["Poland"]}]},
        {**clue, "constraints": [{"kind": "teleport", "value": 1}]},
        {**clue, "constraints": [{"kind": "lat_band", "value": [60, 10]}]},
        {**clue, "bbox": [0.5, 0.5, 0.2, 0.9]},
        {**clue, "skill": "Road Markings"},
        {**clue, "frame_sha256": "f" * 64},
    ):
        assert (await api.post(f"{base}/clues", json=bad)).status_code == 422, bad

    r = await api.post(
        f"/api/geoint/clues/{added['id']}/decide",
        json={
            "status": "rejected",
            "summary": "misread",
            "constraints": [{"kind": "driving_side", "value": "right"}],
        },
    )
    assert r.status_code == 200, r.text
    decided = r.json()
    assert decided["status"] == "rejected" and decided["summary"] == "misread"
    assert decided["constraints"] == [{"kind": "driving_side", "value": "right"}]

    assert (
        await api.post(f"{base}/feedback", json={"text": "left-hand traffic, ignore Europe"})
    ).status_code == 201
    steps = (await api.client.get(f"{base}/steps", params={"after_seq": 1})).json()["items"]
    assert [st["payload"]["action"] for st in steps] == ["clue.add", "clue.reject", "feedback"]
    assert [st["seq"] for st in steps] == [2, 3, 4]
    assert steps[1]["payload"]["edits"]["summary"] == "misread"


async def test_geo010_agent_round_through_the_run_context(api: Api, db: Database) -> None:
    cid, sha = await case_with_image(api)
    inv = await open_investigation(api, cid, sha)
    assert await run_agent(api, cid, investigation_id=inv["id"]) == "succeeded"

    state = (await api.client.get(f"/api/geoint/investigations/{inv['id']}")).json()
    i = state["investigation"]
    assert i["status"] == "waiting" and i["skills"] == ["driving-side@1.0.0"]
    assert i["used"]["rounds"] == 1 and i["used"]["input_tokens"] == 1200
    [clue] = state["clues"]
    assert clue["origin"] == "ai" and clue["status"] == "proposed" and clue["run_id"]
    assert clue["ai_meta"] == AI and clue["skill"] == "driving-side@1.0.0"
    assert clue["constraints"] == [{"kind": "country_not_in", "value": ["GB", "IE"]}]
    warsaw, masovia = state["candidates"]
    assert warsaw["geom"] == WARSAW and warsaw["radius_m"] == 500 and warsaw["supports"] == [clue["id"]]
    assert warsaw["rank"] == 1 and warsaw["score_parts"] == {"supports": 0.8, "model": 0.1}
    assert warsaw["status"] == "proposed" and warsaw["origin"] == "ai"
    assert masovia["geom"]["type"] == "Polygon" and masovia["status"] == "eliminated"
    assert masovia["eliminated_by"].startswith("clue ")
    assert [st["kind"] for st in state["steps"]] == ["operator", "round"]
    async with db.session() as s:
        actions = (await s.scalars(select(AuditLog.action).where(AuditLog.case_id == cid))).all()
    assert {"geoint.clue.create", "geoint.candidate.create"} <= set(actions)

    # Reading another case's investigation fails the run; nothing is written.
    other, other_sha = await case_with_image(api, data=png((9, 9, 9)))
    foreign = await open_investigation(api, other, other_sha)
    assert (
        await run_agent(api, cid, investigation_id=inv["id"], other_investigation_id=foreign["id"])
        == "failed"
    )
    async with db.session() as s:
        n = await s.scalar(
            select(func.count()).select_from(Step).where(Step.investigation_id == foreign["id"])
        )
    assert n == 1


async def test_geo012_confirm_writes_hdgeolocation_and_freezes_agent(api: Api) -> None:
    cid, sha = await case_with_image(api)
    inv = await open_investigation(api, cid, sha)
    assert await run_agent(api, cid, investigation_id=inv["id"]) == "succeeded"
    warsaw, masovia = (await api.client.get(f"/api/geoint/investigations/{inv['id']}")).json()["candidates"]

    r = await api.post(f"/api/geoint/candidates/{masovia['id']}/reject", json={"reason": "too broad"})
    assert r.status_code == 200 and r.json()["status"] == "rejected"

    r = await api.post(f"/api/geoint/candidates/{warsaw['id']}/confirm", json={})
    assert r.status_code == 200, r.text
    confirmed = r.json()
    assert confirmed["status"] == "confirmed" and confirmed["entity_id"].startswith("hd-")
    assert (await api.post(f"/api/geoint/candidates/{warsaw['id']}/confirm", json={})).status_code == 409
    assert (await api.post(f"/api/geoint/candidates/{warsaw['id']}/reject", json={})).status_code == 409

    geo = (await api.client.get(f"/api/entities/{confirmed['entity_id']}")).json()
    assert geo["schema"] == "HdGeolocation" and geo["caption"] == "Warsaw centre"
    props = geo["properties"]
    assert props["latitude"] == ["52.2297"] and props["longitude"] == ["21.0122"]
    assert props["accuracyM"] == ["500"] and props["method"] == ["agent-assisted"]
    assert props["investigation"] == [inv["id"]]
    assert all(st["origin"] == "operator" and st["evidence_sha256"] == sha for st in geo["statements"])
    media = (await api.client.get(f"/api/entities/{props['subject'][0]}")).json()
    assert media["schema"] == "Image" and media["properties"]["contentHash"] == [sha]

    state = (await api.client.get(f"/api/geoint/investigations/{inv['id']}")).json()
    assert state["investigation"]["status"] == "confirmed"
    assert state["steps"][-1]["payload"]["action"] == "candidate.confirm"
    # The agent can't change a confirmed investigation; the operator can still close and reopen it.
    assert await run_agent(api, cid, investigation_id=inv["id"]) == "failed"
    r = await api.patch(f"/api/geoint/investigations/{inv['id']}", json={"status": "closed"})
    assert r.status_code == 200 and r.json()["status"] == "closed"
    assert (
        await api.post(f"/api/geoint/investigations/{inv['id']}/feedback", json={"text": "x"})
    ).status_code == 409
    r = await api.patch(f"/api/geoint/investigations/{inv['id']}", json={"status": "open"})
    assert r.json()["status"] == "confirmed"


async def test_geo012_confirm_area_uses_centroid_and_reuses_media_entity(api: Api) -> None:
    cid, sha = await case_with_image(api)
    inv = await open_investigation(
        api,
        cid,
        sha,
        mode="autopilot",
        budget={"max_rounds": 3, "max_tool_calls": 5, "max_input_tokens": 50000},
    )
    assert inv["mode"] == "autopilot" and inv["budget"]["max_rounds"] == 3
    media = await api.post(
        f"/api/cases/{cid}/entities", json={"schema": "Image", "properties": {"contentHash": [sha]}}
    )
    r = await api.post(
        f"/api/geoint/investigations/{inv['id']}/candidates", json={"geom": SQUARE, "label": ""}
    )
    assert r.status_code == 201 and r.json()["origin"] == "operator"
    bad = await api.post(
        f"/api/geoint/investigations/{inv['id']}/candidates", json={"geom": WARSAW, "supports": ["nope"]}
    )
    assert bad.status_code == 422
    unclosed = {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1]]]}
    assert (
        await api.post(f"/api/geoint/investigations/{inv['id']}/candidates", json={"geom": unclosed})
    ).status_code == 422

    done = (
        await api.post(f"/api/geoint/candidates/{r.json()['id']}/confirm", json={"accuracy_m": 40000})
    ).json()
    props = (await api.client.get(f"/api/entities/{done['entity_id']}")).json()["properties"]
    assert props["subject"] == [media.json()["id"]] and props["method"] == ["manual"]
    assert abs(float(props["latitude"][0]) - 52.5) < 0.01 and abs(float(props["longitude"][0]) - 20.5) < 0.01
    assert props["accuracyM"] == ["40000"]


async def test_geo010_patch_investigation(api: Api) -> None:
    cid, sha = await case_with_image(api)
    inv = await open_investigation(api, cid, sha)
    url = f"/api/geoint/investigations/{inv['id']}"
    r = await api.patch(url, json={"title": "Bridge photo", "mode": "autopilot"})
    assert r.status_code == 200 and r.json()["title"] == "Bridge photo" and r.json()["mode"] == "autopilot"
    assert (await api.patch(url, json={"status": "open"})).json()["status"] == "open"  # already open
    assert (await api.patch(url, json={"status": "running"})).status_code == 422
    assert (
        await api.patch(
            url, json={"budget": {"max_rounds": 0, "max_tool_calls": 1, "max_input_tokens": 5000}}
        )
    ).status_code == 422
    assert (await api.client.get("/api/geoint/investigations/nope")).status_code == 404
