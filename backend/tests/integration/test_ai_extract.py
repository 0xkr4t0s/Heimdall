"""Entity extraction to proposals, through the API, the job runner and the statement store
(08 §3 AI; AI-001, AI-002, AI-006). The model is a scripted FakeProvider: no network."""

from __future__ import annotations

from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import httpx
import pytest
from fastapi import FastAPI
from sqlalchemy import select

from heimdall.adapters.ai_extract import ADAPTER
from heimdall.adapters.registry import Registry
from heimdall.ai.policy import Providers
from heimdall.ai.testing import FakeProvider
from heimdall.api.app import create_app
from heimdall.api.state import AppState
from heimdall.audit.models import AuditLog
from heimdall.auth.service import create_operator
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.models import EvidenceItem
from heimdall.graph.models import Statement
from heimdall.jobs.runner import Deps
from tests.integration.helpers import InlineEnqueuer, make_case
from tests.integration.test_api import PASSWORD, Api
from tests.integration.test_jobs import wait_for

PAGE = Path(__file__).parents[2] / "heimdall/adapters/ai_extract/fixtures/2026-10-11_harbour_blog.html"
REPLY = PAGE.with_name("2026-10-11_harbour_blog.reply.json").read_text()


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
    app: FastAPI = create_app(settings, registry=Registry([ADAPTER], environ={}), enqueuer=enqueuer)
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


async def extract(api: Api, case_id: str, **body: str) -> tuple[str, str]:
    r = await api.post(f"/api/cases/{case_id}/ai/extract", json=body)
    assert r.status_code == 202, r.text
    job = await wait_for(api.deps, r.json()["job_id"], {"succeeded", "failed", "partial"})  # type: ignore[attr-defined]
    return job.status, r.json()["evidence_sha256"]


async def upload_page(api: Api, case_id: str) -> str:
    r = await api.post(
        f"/api/cases/{case_id}/evidence", files={"file": ("post.html", PAGE.read_bytes(), "text/html")}
    )
    assert r.status_code == 201, r.text
    return r.json()["sha256"]


def by_schema(items: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
    return {p["entity_schema"]: p for p in items}


async def test_ai001_ai002_extract_review_accept_edit_and_reject(
    api: Api, db: Database, model: FakeProvider
) -> None:
    case_id = await make_case(db)
    sha = await upload_page(api, case_id)
    model.replies.append(REPLY)
    status, cited = await extract(api, case_id, evidence_sha256=sha)
    assert status == "succeeded" and cited == sha
    assert model.prompts[0].id == "extract_entities.v1"
    assert "Northwind Shipping Ltd" in model.prompts[0].user and "<script" not in model.prompts[0].user

    # Nothing is in the graph yet: proposal-only entities aren't listed (AI-001).
    assert (await api.client.get(f"/api/cases/{case_id}/entities")).json()["items"] == []
    r = await api.client.get(f"/api/cases/{case_id}/ai/proposals")
    assert r.status_code == 200
    proposals = by_schema(r.json()["items"])
    assert set(proposals) == {
        "Vessel", "Company", "Ownership", "Person", "Directorship", "UserAccount", "HdDomain",
    }  # fmt: skip

    # AI-002: each statement names the model and prompt, and cites a passage of the item's text.
    async with db.session() as s:
        text = await s.scalar(
            select(EvidenceItem.text_content).where(
                EvidenceItem.sha256 == sha, EvidenceItem.case_id == case_id
            )
        )
    assert text
    for p in proposals.values():
        assert (p["model"], p["prompt"], p["adapter"], p["entity_live"]) == (
            "claude-test",
            "extract_entities.v1",
            "ai_extract",
            False,
        )
        for st in p["statements"]:
            meta = st["ai_meta"]
            assert st["evidence_sha256"] == sha and st["confidence"] == pytest.approx(0.7)
            assert text[meta["start"] : meta["end"]] == meta["quote"]
    ownership = proposals["Ownership"]
    assert ownership["caption"] and sorted(ownership["targets"].values()) == [
        "Morning Star",
        "Northwind Shipping Ltd",
    ]

    # Accepting the ownership brings the vessel and the company with it: the edge has both ends.
    r = await api.post(f"/api/ai/proposals/{ownership['id']}/accept", json={})
    assert r.status_code == 200, r.text
    listed = (await api.client.get(f"/api/cases/{case_id}/entities")).json()["items"]
    assert sorted(e["schema"] for e in listed) == ["Company", "Ownership", "Vessel"]
    company = proposals["Company"]["entity_id"]
    graph = (await api.client.get(f"/api/cases/{case_id}/graph", params={"root": company})).json()
    assert {(e["schema"], e["source_id"]) for e in graph["edges"]} == {("Ownership", company)}

    # Accept the person with the name corrected and the email left out.
    person = proposals["Person"]
    ids = {st["prop"]: st["id"] for st in person["statements"]}
    r = await api.post(
        f"/api/ai/proposals/{person['id']}/accept",
        json={"statement_ids": [ids["name"]], "edits": {str(ids["name"]): "Jana Kovács"}},
    )
    assert r.status_code == 200, r.text
    detail = r.json()
    assert detail["properties"] == {"name": ["Jana Kovács"]}
    by_origin = {(st["origin"], st["value"]): st for st in detail["statements"]}
    assert by_origin[("operator", "Jana Kovács")]["evidence_sha256"] == sha  # still cites the page
    assert by_origin[("ai", "Jana Kovacs")]["ai_status"] == "rejected"
    assert by_origin[("ai", "jana.kovacs@northwind-shipping.example")]["ai_status"] == "rejected"

    # Reject the domain; it leaves the queue and stays on record.
    r = await api.post(f"/api/ai/proposals/{proposals['HdDomain']['id']}/reject")
    assert r.json() == {"rejected": 1}
    left = by_schema((await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"])
    assert set(left) == {"Directorship", "UserAccount"}
    assert (await api.post(f"/api/ai/proposals/{proposals['HdDomain']['id']}/reject")).status_code == 404

    async with db.session() as s:
        actions = (
            await s.scalars(
                select(AuditLog.action).where(
                    AuditLog.case_id == case_id, AuditLog.action.like("ai_proposal.%")
                )
            )
        ).all()
        domain = await s.scalar(
            select(Statement).where(Statement.entity_id == proposals["HdDomain"]["entity_id"])
        )
    assert sorted(actions) == ["ai_proposal.accept", "ai_proposal.accept", "ai_proposal.reject"]
    assert domain is not None and domain.ai_status == "rejected"


async def test_ai001_bad_accept_requests(api: Api, db: Database, model: FakeProvider) -> None:
    case_id = await make_case(db)
    sha = await upload_page(api, case_id)
    model.replies.append(REPLY)
    await extract(api, case_id, evidence_sha256=sha)
    proposals = by_schema((await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"])
    account = proposals["UserAccount"]
    link = next(st["id"] for st in account["statements"] if st["prop"] == "owner")
    r = await api.post(f"/api/ai/proposals/{account['id']}/accept", json={"edits": {str(link): "someone"}})
    assert r.status_code == 422 and "links can't be edited" in r.json()["detail"]
    r = await api.post(f"/api/ai/proposals/{account['id']}/accept", json={"statement_ids": [999999]})
    assert r.status_code == 422
    assert (await api.post("/api/ai/proposals/nope/accept", json={})).status_code == 404


async def test_ai001_extract_from_a_note_snapshots_it_as_evidence(
    api: Api, db: Database, model: FakeProvider
) -> None:
    case_id = await make_case(db)
    note = await api.post(
        f"/api/cases/{case_id}/notes", json={"body_md": "Met **Ruth Okafor** of Delta Freight today."}
    )
    assert note.status_code == 201, note.text
    model.replies.append(
        '{"entities": [{"ref": "e1", "type": "Person", "properties": '
        '[{"prop": "name", "value": "Ruth Okafor", "quote": "Ruth Okafor"}], "links": []}]}'
    )
    status, sha = await extract(api, case_id, note_id=note.json()["id"])
    assert status == "succeeded"
    async with db.session() as s:
        item = await s.get(EvidenceItem, (sha, case_id))
    assert (
        item is not None and item.original_name == f"note-{note.json()['id']}.md" and item.origin == "upload"
    )
    (proposal,) = (await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"]
    assert proposal["caption"] == "Ruth Okafor" and proposal["statements"][0]["evidence_sha256"] == sha


async def test_ai006_extraction_follows_the_case_policy(api: Api, db: Database, model: FakeProvider) -> None:
    case_id = await make_case(db)
    sha = await upload_page(api, case_id)
    assert (await api.patch(f"/api/cases/{case_id}", json={"llm_policy": "disabled"})).status_code == 200
    r = await api.post(f"/api/cases/{case_id}/ai/extract", json={"evidence_sha256": sha})
    assert r.status_code == 409

    # local_only with no local model configured: the run fails closed, never falls back to Claude.
    assert (await api.patch(f"/api/cases/{case_id}", json={"llm_policy": "local_only"})).status_code == 200
    status, _ = await extract(api, case_id, evidence_sha256=sha)
    assert status == "failed" and model.prompts == []

    r = await api.post(f"/api/cases/{case_id}/ai/extract", json={"evidence_sha256": sha, "note_id": "x"})
    assert r.status_code == 422
