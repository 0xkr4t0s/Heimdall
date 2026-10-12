"""`ctx.read_case` in the worker (`heimdall.jobs.findings`, ADR-0025; AI-003, AI-004): what an `ai`
adapter reading a whole case gets to see, against a real statement store."""

from __future__ import annotations

from typing import Any

import pytest
from pydantic import BaseModel
from redis.asyncio import Redis

from heimdall.adapters.ai_summary import ADAPTER as SUMMARY
from heimdall.adapters.base import Adapter, AdapterMeta, CaseFindings, RunContext, RunSummary
from heimdall.adapters.case_kit import briefing
from heimdall.adapters.registry import Registry
from heimdall.cases.models import Case, Note
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import NotConfigured
from heimdall.core.ids import new_id
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.graph.resolution import merge
from heimdall.graph.service import Source, write_entity
from heimdall.jobs.findings import read_case
from heimdall.jobs.models import AdapterRun, Job
from heimdall.jobs.runner import Deps, _context  # pyright: ignore[reportPrivateUsage]
from tests.integration.helpers import InlineEnqueuer, make_case

OP = Source(origin="operator", actor="operator")
SITE = "https://northwind-shipping.example/"


class UrlInput(BaseModel):
    url: str


def lookup(name: str, *, noisy: bool = False) -> Adapter:
    class Lookup(Adapter):
        meta = AdapterMeta(
            name=name,
            version="1.0.0",
            kind="api",
            title=name,
            source_key=name,
            pivot={"Url": "url"},
        )
        Input = UrlInput
        Result = UrlInput

        async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
            return RunSummary()

        def noisy(self, inp: Any) -> bool:
            return noisy

    return Lookup()


REGISTRY = Registry([lookup("quiet_lookup"), lookup("noisy_lookup", noisy=True), SUMMARY], environ={})
LIMITS: dict[str, Any] = {"max_entities": 50, "max_statements": 40, "max_notes": 40, "note_chars": 2000}


async def write(db: Database, case_id: str, schema: str, props: dict[str, Any]) -> str:
    async with db.session() as s, s.begin():
        return (await write_entity(s, case_id=case_id, schema=schema, props=props, source=OP)).entity.id


async def findings(db: Database, case_id: str, **limits: Any) -> CaseFindings:
    async with db.session() as s:
        return await read_case(s, REGISTRY, case_id, **{**LIMITS, "pivots": True, **limits})


async def add_run(db: Database, case_id: str, adapter: str, status: str, input: dict[str, Any]) -> None:
    async with db.session() as s, s.begin():
        job = Job(id=new_id(), case_id=case_id, input=input, status=status)
        s.add(job)
        await s.flush()
        s.add(
            AdapterRun(
                id=new_id(),
                job_id=job.id,
                adapter=adapter,
                adapter_version="1.0.0",
                config_hash="x",
                input=input,
                status=status,
                queue="default",
            )
        )


async def test_links_first_then_newest_within_the_cap(db: Database) -> None:
    case_id = await make_case(db)
    person = await write(db, case_id, "Person", {"name": "Ann Lee"})
    # The link is the oldest value: newest-first alone would cut it.
    account = await write(
        db, case_id, "UserAccount", {"username": "annlee", "service": "GitHub", "owner": person}
    )
    again = await write(
        db,
        case_id,
        "UserAccount",
        {"service": "GitHub", "username": "annlee", "email": "ann@example.com", "phone": "+44 20 7946 0000"},
    )
    assert again == account
    found = await findings(db, case_id, max_statements=2)
    acc = next(e for e in found.entities if e.id == account)
    assert acc.statements_total == 5
    assert acc.statements[0].prop == "owner"  # the link survives the cap
    assert acc.statements[0].target_caption == "Ann Lee"
    assert "3 more values not shown" in briefing(found, max_chars=60_000).text


async def test_caps_on_entities_and_notes(db: Database) -> None:
    case_id = await make_case(db)
    for name in ("Ann Lee", "Bo Chan", "Cy Diaz"):
        await write(db, case_id, "Person", {"name": name})
    async with db.session() as s, s.begin():
        for body in ("first note", "second note", "a third and rather long note", "   "):
            s.add(Note(id=new_id(), case_id=case_id, body_md=body))
    found = await findings(db, case_id, max_entities=2, max_notes=2, note_chars=10)
    assert (len(found.entities), found.entities_total) == (2, 3)
    assert (len(found.notes), found.notes_total) == (2, 3)  # the blank note doesn't count
    assert all(len(n.text) <= 10 for n in found.notes)
    assert any(n.truncated for n in found.notes)


async def test_a_merged_entity_shows_on_its_root(db: Database) -> None:
    case_id = await make_case(db)
    kept = await write(db, case_id, "Person", {"name": "Ann Lee"})
    gone = await write(db, case_id, "Person", {"name": "A. Lee", "email": "ann@example.com"})
    async with db.session() as s, s.begin():
        await merge(s, kept, gone)
    found = await findings(db, case_id)
    (ann,) = found.entities
    assert ann.id == kept
    assert {st.value for st in ann.statements} >= {"Ann Lee", "A. Lee", "ann@example.com"}


async def test_pivots_on_offer_skip_noisy_and_runs_that_happened(db: Database) -> None:
    case_id = await make_case(db)
    await write(db, case_id, "Company", {"name": "Northwind Shipping Ltd", "website": SITE})
    offered = {p.adapter for p in (await findings(db, case_id)).pivots}
    assert offered == {"quiet_lookup"}  # noisy runs only when the case allows them

    async with db.session() as s, s.begin():
        case = await s.get(Case, case_id)
        assert case is not None
        case.noisy_actions = True
    assert {p.adapter for p in (await findings(db, case_id)).pivots} == {"quiet_lookup", "noisy_lookup"}

    await add_run(db, case_id, "quiet_lookup", "failed", {"url": SITE})
    assert "quiet_lookup" in {p.adapter for p in (await findings(db, case_id)).pivots}  # failed: offer again
    await add_run(db, case_id, "quiet_lookup", "queued", {"url": SITE, "depth": 1})
    await add_run(db, case_id, "noisy_lookup", "succeeded", {"url": SITE})
    assert (await findings(db, case_id)).pivots == []
    assert (await findings(db, case_id, pivots=False)).pivots == []


@pytest.fixture
async def deps(settings: Settings, db: Database, redis: Redis) -> Deps:
    enqueuer = InlineEnqueuer()
    d = Deps(db, redis, FilesystemBlobStore(settings.evidence_dir), REGISTRY, settings, enqueuer)
    enqueuer.deps = d
    return d


async def test_only_ai_adapters_read_the_case(deps: Deps, db: Database) -> None:
    case_id = await make_case(db)
    route = ResolvedRoute("direct", None)
    quiet = REGISTRY.get("quiet_lookup")
    assert quiet is not None
    ctx = _context(deps, quiet, "run", "job", case_id, route)
    with pytest.raises(NotConfigured):
        await ctx.read_case()
    summary = REGISTRY.get("ai_summary")
    assert summary is not None
    ok = _context(deps, summary, "run", "job", case_id, route)
    assert (await ok.read_case()).entities == []
    await ctx.aclose()
    await ok.aclose()
