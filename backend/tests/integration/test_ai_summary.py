"""Case summaries and next-step suggestions through the API, the job runner and the statement store
(08 §3 AI; AI-003, AI-004, AI-002). The model is a scripted FakeProvider: no network."""

from __future__ import annotations

import json
from collections.abc import AsyncIterator
from typing import Any

import httpx
import pytest
from fastapi import FastAPI
from pydantic import BaseModel

from heimdall.adapters.ai_extract import ADAPTER as EXTRACT
from heimdall.adapters.ai_suggest import ADAPTER as SUGGEST
from heimdall.adapters.ai_summary import ADAPTER as SUMMARY
from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary
from heimdall.adapters.registry import Registry
from heimdall.ai.policy import Providers
from heimdall.ai.testing import FakeProvider
from heimdall.api.app import create_app
from heimdall.api.state import AppState
from heimdall.auth.service import create_operator
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.jobs.runner import Deps
from tests.integration.helpers import InlineEnqueuer, make_case
from tests.integration.test_api import PASSWORD, Api
from tests.integration.test_jobs import wait_for

SITE = "https://northwind-shipping.example/"


class LookupInput(BaseModel):
    url: str


class Lookup(Adapter):
    """A pivot target that does nothing: it takes an entity's URL (GRAPH-007)."""

    meta = AdapterMeta(
        name="test_lookup",
        version="1.0.0",
        kind="api",
        title="Site lookup",
        source_key="test",
        pivot={"Url": "url"},
        egress={"default_route": "direct"},  # type: ignore[arg-type]
    )
    Input = LookupInput
    Result = LookupInput

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        return RunSummary(message="looked")


@pytest.fixture
def routes(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HEIMDALL_EGRESS__ROUTES", '{"direct":{}, "vpn":{}}')


@pytest.fixture
def model() -> FakeProvider:
    return FakeProvider(model="claude-test")


@pytest.fixture
async def api(
    routes: None, settings: Settings, db: Database, redis: Any, model: FakeProvider
) -> AsyncIterator[Api]:
    async with db.session() as s, s.begin():
        new = await create_operator(s, username="operator", password=PASSWORD)
    enqueuer = InlineEnqueuer()
    registry = Registry([EXTRACT, SUMMARY, SUGGEST, Lookup()], environ={})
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
            providers=lambda: Providers(hosted=model, local=None),
        )
        transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
        async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as client:
            a = Api(client, new.totp_secret)
            assert (await a.login()).status_code == 200
            a.deps = enqueuer.deps  # type: ignore[attr-defined]
            yield a
        await enqueuer.drain()


async def run_job(api: Api, path: str, **body: Any) -> str:
    r = await api.post(path, json=body)
    assert r.status_code == 202, r.text
    job = await wait_for(api.deps, r.json()["job_id"], {"succeeded", "failed", "partial"})  # type: ignore[attr-defined]
    assert job.status == "succeeded", job.status
    return job.id


async def seed(api: Api, model: FakeProvider, case_id: str) -> dict[str, Any]:
    """A company with a website (the operator's), a note about it, and an extraction whose
    proposal is never accepted."""
    r = await api.post(
        f"/api/cases/{case_id}/entities",
        json={"schema": "Company", "properties": {"name": ["Northwind Shipping Ltd"], "website": [SITE]}},
    )
    assert r.status_code == 201, r.text
    company = r.json()
    r = await api.post(
        f"/api/cases/{case_id}/notes",
        json={"body_md": "Registry lookup pending for Northwind.", "entity_id": company["id"]},
    )
    assert r.status_code == 201, r.text
    text = "Bob Hiddenfield was seen at the harbour."
    r = await api.post(
        f"/api/cases/{case_id}/evidence", files={"file": ("t.txt", text.encode(), "text/plain")}
    )
    assert r.status_code == 201, r.text
    bob = {"prop": "name", "value": "Bob Hiddenfield", "quote": "Bob Hiddenfield was seen"}
    model.replies.append(
        json.dumps({"entities": [{"ref": "e1", "type": "Person", "properties": [bob], "links": []}]})
    )
    await run_job(api, f"/api/cases/{case_id}/ai/extract", evidence_sha256=r.json()["sha256"])
    return company


async def test_ai003_ai002_summary_cites_live_statements_and_notes(
    api: Api, db: Database, model: FakeProvider
) -> None:
    case_id = await make_case(db, "Morning Star ownership")
    company = await seed(api, model, case_id)
    assert (await api.client.get(f"/api/cases/{case_id}/ai/summary")).json() == {
        "latest": None,
        "pending_job_id": None,
    }
    model.replies.append(
        json.dumps(
            {
                "sections": [
                    {
                        "title": "Companies",
                        "points": [
                            {"text": "Northwind Shipping Ltd runs a website.", "facts": ["F1", "F2"]},
                            {"text": "Bob Hiddenfield works there.", "facts": ["F9"]},
                        ],
                    }
                ],
                "open_questions": [{"text": "Who directs Northwind?", "facts": ["N1"]}],
            }
        )
    )
    job_id = await run_job(api, f"/api/cases/{case_id}/ai/summary", focus="the company")
    prompt = model.prompts[-1]
    assert prompt.id == "case_summary.v1"
    assert "Northwind Shipping Ltd" in prompt.user and SITE in prompt.user
    assert "Registry lookup pending" in prompt.user and "the company" in prompt.user
    assert "Hiddenfield" not in prompt.user  # an open proposal isn't a finding (AI-001)

    r = await api.client.get(f"/api/cases/{case_id}/ai/summary")
    assert r.status_code == 200
    body = r.json()
    latest = body["latest"]
    assert body["pending_job_id"] is None
    assert (latest["job_id"], latest["model"], latest["prompt"], latest["focus"]) == (
        job_id,
        "claude-test",
        "case_summary.v1",
        "the company",
    )
    (section,) = latest["sections"]
    (point,) = section["points"]  # the point citing nothing the case file holds is dropped
    assert point["text"] == "Northwind Shipping Ltd runs a website."
    statements = {st["id"]: st for st in company["statements"]}
    for c in point["citations"]:
        assert c["entity_id"] == company["id"] and c["statement_id"] in statements
        assert c["source"] == "operator" and c["evidence_sha256"] is None
    (question,) = latest["open_questions"]
    assert question["citations"][0]["note_id"] and question["citations"][0]["entity_id"] == company["id"]
    assert any("F9" in d for d in latest["dropped"])


async def test_ai004_suggestions_offer_unrun_pivots_and_start_in_one_click(
    api: Api, db: Database, model: FakeProvider
) -> None:
    case_id = await make_case(db)
    await seed(api, model, case_id)
    model.replies.append(
        json.dumps(
            {"suggestions": [{"option": "P1", "why": "The site may name directors.", "facts": ["N1"]}]}
        )
    )
    await run_job(api, f"/api/cases/{case_id}/ai/suggestions")
    assert model.prompts[-1].id == "suggest_pivots.v1"
    assert f"P1 Site lookup on Url {SITE}" in model.prompts[-1].user

    latest = (await api.client.get(f"/api/cases/{case_id}/ai/suggestions")).json()["latest"]
    (s,) = latest["suggestions"]
    assert (s["adapter"], s["input"], s["enabled"], s["started_job_id"]) == (
        "test_lookup",
        {"url": SITE},
        True,
        None,
    )
    assert s["caption"] == "Northwind Shipping Ltd" and s["citations"][0]["note_id"]

    # One click: the suggestion's input starts the job as it stands, and the suggestion shows it.
    started = await run_job(api, f"/api/cases/{case_id}/jobs", adapters=[s["adapter"]], input=s["input"])
    (s,) = (await api.client.get(f"/api/cases/{case_id}/ai/suggestions")).json()["latest"]["suggestions"]
    assert (s["started_job_id"], s["started_status"]) == (started, "succeeded")

    # The run has happened, so nothing is left on offer: the model isn't asked again.
    asked = len(model.prompts)
    await run_job(api, f"/api/cases/{case_id}/ai/suggestions")
    assert len(model.prompts) == asked
    latest = (await api.client.get(f"/api/cases/{case_id}/ai/suggestions")).json()["latest"]
    assert latest["suggestions"] == [] and latest["options"] == 0


async def test_ai003_ai004_refused_when_ai_is_off(api: Api, db: Database) -> None:
    case_id = await make_case(db)
    r = await api.patch(f"/api/cases/{case_id}", json={"llm_policy": "disabled"})
    assert r.status_code == 200, r.text
    for path in ("summary", "suggestions"):
        r = await api.post(f"/api/cases/{case_id}/ai/{path}", json={})
        assert r.status_code == 409
    assert (await api.post("/api/cases/nope/ai/summary", json={})).status_code == 404
    assert (await api.client.get("/api/cases/nope/ai/suggestions")).status_code == 404
