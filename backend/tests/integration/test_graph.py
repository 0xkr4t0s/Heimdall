"""Statement store, emit_entity, edges and neighbourhoods (08 §3 Graph, GRAPH-002, AI-001)."""

from __future__ import annotations

from datetime import UTC, datetime, timedelta
from typing import Any

import pytest
from pydantic import BaseModel
from redis.asyncio import Redis
from sqlalchemy import func, select

from heimdall.adapters.base import RunContext, RunSummary
from heimdall.adapters.demo_echo import DemoEcho
from heimdall.adapters.registry import Registry
from heimdall.audit.models import AuditLog
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.graph import queries
from heimdall.graph.models import Edge, Entity, Statement
from heimdall.graph.service import GraphError, Source, retract_statement, write_entity
from heimdall.jobs.models import AdapterRun, RunEvent
from heimdall.jobs.runner import Deps
from heimdall.jobs.service import create_job
from tests.integration.helpers import InlineEnqueuer, make_case
from tests.integration.test_jobs import wait_for

OP = Source(origin="operator", actor="operator")
AI_PROVENANCE = {"provider": "anthropic", "model": "claude-test", "prompt": "extract_entities.v1"}


def emitter(name: str, kind: str = "api") -> DemoEcho:
    """An adapter that captures a page and emits an account, its owner and the owner's email."""

    class Emits(DemoEcho):
        meta = DemoEcho.meta.model_copy(update={"name": name, "source_key": name, "kind": kind}, deep=True)

        async def run(self, ctx: RunContext, inp: BaseModel) -> RunSummary:
            page = await ctx.capture(b"<html>jdoe on GitHub</html>", mime="text/html")
            ai = AI_PROVENANCE if kind == "ai" else None
            person = await ctx.emit_entity(
                "Person", {"name": "John Doe", "email": "John@Example.com"}, evidence=page, ai=ai
            )
            await ctx.emit_entity(
                "UserAccount",
                {"service": "GitHub", "username": "jdoe", "owner": person, "email": "john@example.com"},
                evidence=page,
                ai=ai,
            )
            return RunSummary(message="emitted", results=0, evidence=1)

    return Emits()


@pytest.fixture
async def deps(settings: Settings, db: Database, redis: Redis) -> Deps:
    registry = Registry(
        [emitter("emit_a"), emitter("emit_b", kind="tool"), emitter("emit_ai", "ai")], environ={}
    )
    enqueuer = InlineEnqueuer()
    d = Deps(db, redis, FilesystemBlobStore(settings.evidence_dir), registry, settings, enqueuer)
    enqueuer.deps = d
    return d


async def run_job(deps: Deps, case_id: str, adapter: str) -> str:
    job = await create_job(
        deps.db,
        deps.redis,
        deps.enqueuer,
        deps.registry,
        case_id=case_id,
        adapters=[adapter],
        input={"message": "x"},
    )
    assert (await wait_for(deps, job.id, {"succeeded", "partial", "failed"})).status == "succeeded"
    return job.id


async def account_of(db: Database, case_id: str) -> Entity:
    async with db.session() as s:
        account = await s.scalar(
            select(Entity).where(Entity.case_id == case_id, Entity.schema == "UserAccount")
        )
    assert account is not None
    return account


async def test_graph002_emit_entity_writes_statements_with_provenance(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    job_id = await run_job(deps, case_id, "emit_a")
    account = await account_of(deps.db, case_id)
    async with deps.db.session() as s:
        run = await s.scalar(select(AdapterRun).where(AdapterRun.job_id == job_id))
        statements = await queries.statements_of(s, account.id)
        events = (
            await s.scalars(select(RunEvent).where(RunEvent.job_id == job_id, RunEvent.type == "entity"))
        ).all()
        audited = await s.scalar(
            select(func.count())
            .select_from(AuditLog)
            .where(AuditLog.action == "statement.create", AuditLog.case_id == case_id)
        )
    assert run is not None and account.caption == "jdoe" and account.fingerprint
    assert {st.prop for st in statements} == {"service", "username", "owner", "email"}
    for st in statements:
        assert (st.origin, st.adapter, st.run_id, st.confidence, st.ai_status) == (
            "adapter",
            "emit_a",
            run.id,
            1.0,
            None,
        )
        assert st.evidence_sha256 and st.observed_at and st.first_seen == st.last_seen
    assert [e.payload["schema"] for e in events] == ["Person", "UserAccount"]
    assert audited == 2


async def test_graph002_two_adapters_one_entity_statements_from_both(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    await run_job(deps, case_id, "emit_a")
    await run_job(deps, case_id, "emit_b")
    await run_job(deps, case_id, "emit_a")  # seen again: last_seen moves, no new rows
    account = await account_of(deps.db, case_id)
    async with deps.db.session() as s:
        accounts = await s.scalar(
            select(func.count()).select_from(Entity).where(Entity.schema == "UserAccount")
        )
        rows = (
            await s.scalars(
                select(Statement).where(Statement.entity_id == account.id, Statement.prop == "username")
            )
        ).all()
    assert accounts == 1
    by_adapter = {st.adapter: st for st in rows}
    assert set(by_adapter) == {"emit_a", "emit_b"}
    # Same blob, same adapter, same value: one statement, re-observed.
    assert by_adapter["emit_a"].last_seen > by_adapter["emit_a"].first_seen


async def test_ai001_ai_statements_are_proposed_and_stay_out_of_the_graph(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    await run_job(deps, case_id, "emit_ai")
    account = await account_of(deps.db, case_id)
    async with deps.db.session() as s:
        statements = await queries.statements_of(s, account.id)
        edges = await s.scalar(select(func.count()).select_from(Edge).where(Edge.case_id == case_id))
    assert {st.ai_status for st in statements} == {"proposed"} and {st.origin for st in statements} == {"ai"}
    assert all(st.confidence == pytest.approx(0.7) for st in statements)
    assert all(st.ai_meta == AI_PROVENANCE for st in statements)  # AI-002: model and prompt version
    assert edges == 0 and account.caption == "User account"  # FtM's label: no accepted values yet


async def write(db: Database, case_id: str, schema: str, props: dict[str, Any], source: Source = OP) -> str:
    async with db.session() as s, s.begin():
        return (await write_entity(s, case_id=case_id, schema=schema, props=props, source=source)).entity.id


async def test_graph002_edges_follow_statements_and_retraction(db: Database) -> None:
    case_id = await make_case(db)
    acme = await write(
        db, case_id, "Company", {"name": "Acme Ltd", "jurisdiction": "gb", "registrationNumber": "00445790"}
    )
    jane = await write(db, case_id, "Person", {"name": "Jane Doe"})
    own = await write(db, case_id, "Ownership", {"owner": jane, "asset": acme, "percentage": "60"})
    async with db.session() as s:
        edges = (await s.scalars(select(Edge).where(Edge.case_id == case_id))).all()
    assert [(e.source_id, e.target_id, e.rel_entity_id, e.schema) for e in edges] == [
        (jane, acme, own, "Ownership")
    ]

    async with db.session() as s, s.begin():
        owner = await s.scalar(select(Statement).where(Statement.entity_id == own, Statement.prop == "owner"))
        assert owner is not None
        await retract_statement(s, owner.id)
    async with db.session() as s:
        assert await s.scalar(select(func.count()).select_from(Edge).where(Edge.case_id == case_id)) == 0
        assert len(await queries.statements_of(s, own, include_retracted=True)) == 3
        actions = (
            await s.scalars(select(AuditLog.action).where(AuditLog.subject_id == own).order_by(AuditLog.id))
        ).all()
    assert actions == ["statement.create", "statement.retract"]


async def test_ti001_certificate_use_is_one_edge_however_often_it_is_emitted(db: Database) -> None:
    """ti_crtsh writes `HdUsesCertificate` on every run; keyed by (domain, certificate) it stays one."""
    case_id = await make_case(db)
    www = await write(
        db, case_id, "HdDomain", {"name": "www.example.com", "registrableDomain": "example.com"}
    )
    cert = await write(
        db,
        case_id,
        "HdCertificate",
        {
            "sha256": "6e060eb8504f062fdadc1a3c6adc730eba2b8b6b1c01d4ebbe57fc4e1aef145b",
            "serial": "0466bd9284a50e7ab43f5e4c87f1c80d2a1b",
            "issuer": "C=US, O=Let's Encrypt, CN=R11",
            "subject": "www.example.com",
            "sans": ["www.example.com", "*.example.com"],
            "notBefore": "2026-09-20T07:32:51",
            "notAfter": "2026-12-19T07:32:50",
            "ctLogIds": "crt.sh:9001",
        },
    )
    first = await write(db, case_id, "HdUsesCertificate", {"domain": www, "certificate": cert})
    again = await write(db, case_id, "HdUsesCertificate", {"domain": www, "certificate": cert})
    async with db.session() as s:
        edges = (await s.scalars(select(Edge).where(Edge.case_id == case_id))).all()
    assert first == again
    assert [(e.source_id, e.target_id, e.schema) for e in edges] == [(www, cert, "HdUsesCertificate")]


async def test_graph002_references_must_name_an_entity_of_the_case(db: Database) -> None:
    case_a, case_b = await make_case(db), await make_case(db)
    other = await write(db, case_b, "Person", {"name": "Elsewhere"})
    with pytest.raises(GraphError, match="no such entity in this case"):
        await write(db, case_a, "UserAccount", {"username": "x", "service": "github", "owner": other})
    with pytest.raises(GraphError, match="not a valid date"):
        await write(db, case_a, "Person", {"name": "x", "birthDate": "yesterday"})


async def test_graph_neighbourhood_walks_edges_both_ways(db: Database) -> None:
    case_id = await make_case(db)
    jane = await write(db, case_id, "Person", {"name": "Jane Doe"})
    acme = await write(db, case_id, "Company", {"name": "Acme", "leiCode": "5493001KJTIIGC8Y1R12"})
    sub = await write(
        db, case_id, "Company", {"name": "Acme Sub", "jurisdiction": "gb", "registrationNumber": "123"}
    )
    acct = await write(db, case_id, "UserAccount", {"service": "x", "username": "jane", "owner": jane})
    await write(db, case_id, "Ownership", {"owner": jane, "asset": acme})
    await write(db, case_id, "Ownership", {"owner": acme, "asset": sub})
    lonely = await write(db, case_id, "Person", {"name": "Nobody"})

    async with db.session() as s:
        one = await queries.neighbourhood(s, case_id, acme, depth=1)
        two = await queries.neighbourhood(s, case_id, acme, depth=2)
        people = await queries.neighbourhood(s, case_id, sub, depth=3, schemata=["Company"])
        capped = await queries.neighbourhood(s, case_id, jane, depth=3, limit=2)
        alone = await queries.neighbourhood(s, case_id, lonely, depth=2)
    assert {(n.entity.id, n.depth) for n in one.nodes} == {(acme, 0), (jane, 1), (sub, 1)}
    assert len(one.edges) == 2
    assert {(n.entity.id, n.depth) for n in two.nodes} == {(acme, 0), (jane, 1), (sub, 1), (acct, 2)}
    assert {(e.source_id, e.target_id) for e in two.edges} == {(jane, acme), (acme, sub), (acct, jane)}
    assert {n.entity.id for n in people.nodes} == {sub, acme}
    assert capped.truncated and capped.nodes[0].entity.id == jane
    assert [n.entity.id for n in alone.nodes] == [lonely] and alone.edges == []


async def test_graph_values_are_pivots_across_cases(db: Database) -> None:
    case_a, case_b = await make_case(db), await make_case(db)
    a = await write(db, case_a, "Person", {"name": "A", "email": "Jane.Doe@Example.com"})
    b = await write(
        db, case_b, "UserAccount", {"service": "x", "username": "jd", "email": "jane.doe@example.COM"}
    )
    async with db.session() as s:
        everywhere = await queries.find_by_value(s, "JANE.DOE@example.com")
        in_a = await queries.find_by_value(s, "jane.doe@example.com", case_id=case_a)
    assert {h.entity.id for h in everywhere} == {a, b}
    assert [h.entity.id for h in in_a] == [a]


async def test_core002_case_delete_cascades_operator_entities(db: Database) -> None:
    from heimdall.cases.service import create_note, delete_case

    case_id = await make_case(db)
    person = await write(db, case_id, "Person", {"name": "Jane"})
    async with db.session() as s, s.begin():
        await create_note(s, case_id, body_md="seen at the port", entity_id=person)
    async with db.session() as s, s.begin():
        await delete_case(s, case_id)
    async with db.session() as s:
        assert await s.get(Entity, person) is None


async def test_graph005_source_and_time_filters(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    await run_job(deps, case_id, "emit_a")
    account = (await account_of(deps.db, case_id)).id
    async with deps.db.session() as s:
        person = await s.scalar(select(Entity.id).where(Entity.case_id == case_id, Entity.schema == "Person"))
    assert person is not None
    acme = await write(deps.db, case_id, "Company", {"name": "Acme", "leiCode": "5493001KJTIIGC8Y1R12"})
    await write(deps.db, case_id, "Ownership", {"owner": person, "asset": acme})
    only = queries.GraphFilter

    async with deps.db.session() as s:
        everything = await queries.case_graph(s, case_id)
        from_a = await queries.neighbourhood(s, case_id, account, depth=3, flt=only(sources=("emit_a",)))
        by_hand = await queries.neighbourhood(s, case_id, account, depth=3, flt=only(sources=("operator",)))
        by_hand_case = await queries.case_graph(s, case_id, flt=only(sources=("operator",)))
        later = only(since=datetime.now(UTC) + timedelta(hours=1))
        nothing_new = await queries.case_graph(s, case_id, flt=later)
        root_only = await queries.neighbourhood(s, case_id, account, depth=3, flt=later)
        recent = await queries.case_graph(s, case_id, flt=only(since=datetime.now(UTC) - timedelta(hours=1)))
        facets = await queries.facets(s, case_id)

    # Interval entities (the Ownership) are edges, never nodes.
    assert {n.entity.id for n in everything.nodes} == {account, person, acme}
    assert {(e.source_id, e.target_id) for e in everything.edges} == {(account, person), (person, acme)}
    assert {n.entity.id for n in from_a.nodes} == {account, person}
    # The account → owner edge comes from emit_a's statements, so an operator-only walk can't take it.
    assert [n.entity.id for n in by_hand.nodes] == [account] and by_hand.edges == []
    assert [n.entity.id for n in by_hand_case.nodes] == [acme]
    assert nothing_new.nodes == [] and [n.entity.id for n in root_only.nodes] == [account]
    assert {n.entity.id for n in recent.nodes} == {account, person, acme}
    assert facets.schemata == {"Company": 1, "Person": 1, "UserAccount": 1}
    assert facets.sources == {"emit_a": 2, "operator": 1}
    assert facets.seen_from is not None and facets.seen_to is not None
