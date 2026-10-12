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
from heimdall.cases.models import Case
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.models import EvidenceItem
from heimdall.evidence.service import Provenance, capture_bytes
from heimdall.graph.models import Statement
from heimdall.jobs.models import AdapterRun, Job, RunResult
from heimdall.jobs.runner import Deps, execute_run
from heimdall.jobs.service import create_job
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


async def test_ai001_a_link_to_a_rejected_entity_is_refused(
    api: Api, db: Database, model: FakeProvider
) -> None:
    case_id = await make_case(db)
    sha = await upload_page(api, case_id)
    model.replies.append(REPLY)
    await extract(api, case_id, evidence_sha256=sha)
    proposals = by_schema((await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"])
    assert (await api.post(f"/api/ai/proposals/{proposals['Person']['id']}/reject")).status_code == 200
    r = await api.post(f"/api/ai/proposals/{proposals['Directorship']['id']}/accept", json={})
    assert r.status_code == 409 and "isn't in the graph" in r.json()["detail"]
    # Nothing was written: the directorship is still open, and no edge exists.
    left = by_schema((await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"])
    assert "Directorship" in left
    # An edit that clears the value is refused up front.
    company = left["Company"]
    name = next(st["id"] for st in company["statements"] if st["prop"] == "name")
    r = await api.post(f"/api/ai/proposals/{company['id']}/accept", json={"edits": {str(name): "  "}})
    assert r.status_code == 422 and "can't be empty" in r.json()["detail"]

    # Unticking the link to the rejected person accepts the rest.
    ds = left["Directorship"]
    keep = [st["id"] for st in ds["statements"] if st["prop"] != "director"]
    r = await api.post(f"/api/ai/proposals/{ds['id']}/accept", json={"statement_ids": keep})
    assert r.status_code == 200, r.text
    assert "director" not in r.json()["properties"]


async def test_ai002_a_second_extraction_has_its_own_proposals_and_provenance(
    api: Api, db: Database, model: FakeProvider
) -> None:
    case_id = await make_case(db)
    sha = await upload_page(api, case_id)
    model.replies.append(REPLY)
    await extract(api, case_id, evidence_sha256=sha)
    first = by_schema((await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"])
    assert (await api.post(f"/api/ai/proposals/{first['Vessel']['id']}/accept", json={})).status_code == 200
    assert (await api.post(f"/api/ai/proposals/{first['HdDomain']['id']}/reject")).status_code == 200

    model.model = "claude-test-2"
    model.replies.append(REPLY)
    status, _ = await extract(api, case_id, evidence_sha256=sha)
    assert status == "succeeded"
    items = (await api.client.get(f"/api/cases/{case_id}/ai/proposals")).json()["items"]
    second = [p for p in items if p["model"] == "claude-test-2"]
    schemata = {p["entity_schema"] for p in second}
    # The vessel is already in the graph: nothing to decide, so it isn't proposed again. The
    # rejected domain is proposed again, under the new run, with the new model on it.
    assert "Vessel" not in schemata and "HdDomain" in schemata
    domain = next(p for p in second if p["entity_schema"] == "HdDomain")
    assert domain["id"] != first["HdDomain"]["id"]
    assert {st["ai_meta"]["model"] for st in domain["statements"]} == {"claude-test-2"}
    # The first run's still-open proposals stay in their own groups.
    assert {p["id"] for p in items if p["model"] == "claude-test"} == {
        first[s]["id"] for s in ("Company", "Ownership", "Person", "Directorship", "UserAccount")
    }
    async with db.session() as s:
        results = (
            await s.scalars(
                select(RunResult.payload)
                .join(AdapterRun, AdapterRun.id == RunResult.run_id)
                .join(Job, Job.id == AdapterRun.job_id)
                .where(Job.case_id == case_id)
                .order_by(RunResult.created_at)
            )
        ).all()
    latest = results[-1]
    assert "Vessel" not in {e["entity_schema"] for e in latest["entities"]}  # reports what was proposed
    assert any("already in the graph" in d for d in latest["dropped"])


class FlipsPolicy(FakeProvider):
    """Answers, then the operator switches the case to `disabled` while the run goes on."""

    db: Database | None = None
    case_id: str = ""

    async def structured(self, prompt: Any, schema: Any, *, max_tokens: int | None = None) -> Any:
        out = await super().structured(prompt, schema, max_tokens=max_tokens)
        assert self.db is not None
        async with self.db.session() as s, s.begin():
            case = await s.get(Case, self.case_id)
            assert case is not None
            case.llm_policy = "disabled"
        return out


async def test_ai006_a_policy_change_stops_a_running_extraction(
    routes: None, settings: Settings, db: Database, redis: Any
) -> None:
    case_id = await make_case(db)
    flips = FlipsPolicy(model="claude-test", replies=['{"entities": []}'] * 2)
    flips.db, flips.case_id = db, case_id
    store = FilesystemBlobStore(settings.evidence_dir)
    enqueuer = InlineEnqueuer()
    deps = Deps(
        db, redis, store, Registry([ADAPTER], environ={}), settings, enqueuer,
        providers=lambda: Providers(hosted=flips, local=None),
    )  # fmt: skip
    enqueuer.deps = deps
    text = ("Ann Lee met Bob Stone at the harbour office. " * 600).encode()  # two chunks
    async with db.session() as s, s.begin():
        ref = await capture_bytes(
            s, store, case_id=case_id, data=text,
            provenance=Provenance(origin="upload", actor="operator", original_name="long.txt"),
        )  # fmt: skip
    job = await create_job(
        db, redis, enqueuer, deps.registry, case_id=case_id, adapters=["ai_extract"],
        input={"evidence_sha256": ref.sha256},
    )  # fmt: skip
    done = await wait_for(deps, job.id, {"succeeded", "failed", "partial"})
    assert done.status == "failed"
    assert len(flips.prompts) == 1  # the second chunk was never sent
    run = done.runs[0]
    assert run.error_class == "AiDisabled"
    await enqueuer.drain()


class Holds:
    """An enqueuer that keeps runs queued, so the case can change before a worker takes them."""

    def __init__(self) -> None:
        self.runs: list[str] = []

    async def enqueue(self, run_id: str, queue: str, attempt: int, defer_s: float = 0) -> None:
        self.runs.append(run_id)


async def test_ai006_disabling_after_the_job_is_queued_sends_nothing(
    routes: None, settings: Settings, db: Database, redis: Any, model: FakeProvider
) -> None:
    case_id = await make_case(db)
    store = FilesystemBlobStore(settings.evidence_dir)
    holds = Holds()
    deps = Deps(
        db, redis, store, Registry([ADAPTER], environ={}), settings, holds,
        providers=lambda: Providers(hosted=model, local=None),
    )  # fmt: skip
    async with db.session() as s, s.begin():
        ref = await capture_bytes(
            s, store, case_id=case_id, data=b"Ann Lee met Bob Stone.",
            provenance=Provenance(origin="upload", actor="operator", original_name="t.txt"),
        )  # fmt: skip
    job = await create_job(
        db, redis, holds, deps.registry, case_id=case_id, adapters=["ai_extract"],
        input={"evidence_sha256": ref.sha256},
    )  # fmt: skip
    async with db.session() as s, s.begin():
        case = await s.get(Case, case_id)
        assert case is not None
        case.llm_policy = "disabled"
    (run_id,) = holds.runs
    assert await execute_run(deps, run_id) == "failed"
    assert model.prompts == []
    async with db.session() as s:
        run = await s.get(AdapterRun, run_id)
    assert run is not None and run.error_class == "AiDisabled"
    assert job.id
