"""Entity resolution: strong-ID auto-merge, suggestions, merge, undo and split (08 §3 Graph,
GRAPH-003, GRAPH-004)."""

from __future__ import annotations

from typing import Any

import pytest
from sqlalchemy import func, select

from heimdall.audit.models import AuditLog
from heimdall.core.db import Database
from heimdall.graph import queries, resolution
from heimdall.graph.models import Edge, Entity, MergeLog, MergeSuggestion, Statement
from heimdall.graph.service import GraphError, Source, write_entity
from heimdall.jobs.runner import Deps
from tests.integration.helpers import make_case
from tests.integration.test_graph import deps, run_job

__all__ = ["deps"]

OP = Source(origin="operator", actor="operator")


def adapter(name: str) -> Source:
    return Source(origin="adapter", actor=f"adapter:{name}", adapter=name)


async def write(
    db: Database, case_id: str, schema: str, props: dict[str, Any], source: Source = OP, **kw: Any
) -> str:
    async with db.session() as s, s.begin():
        written = await write_entity(s, case_id=case_id, schema=schema, props=props, source=source, **kw)
        return written.entity.id


async def get(db: Database, entity_id: str) -> Entity:
    async with db.session() as s:
        entity = await s.get(Entity, entity_id)
    assert entity is not None
    return entity


async def snapshot(db: Database, case_id: str) -> dict[str, Any]:
    """Everything a merge touches and undo must restore."""
    async with db.session() as s:
        entities = (await s.scalars(select(Entity).where(Entity.case_id == case_id))).all()
        edges = (await s.scalars(select(Edge).where(Edge.case_id == case_id))).all()
        counts = dict(
            (
                await s.execute(
                    select(Statement.entity_id, func.count())
                    .where(Statement.case_id == case_id, Statement.retracted_at.is_(None))
                    .group_by(Statement.entity_id)
                )
            ).all()
        )
    return {
        "entities": sorted((e.id, e.schema, e.caption, e.merged_into) for e in entities),
        "edges": sorted((e.entity_id, e.source_id, e.target_id, e.rel_entity_id, e.prop) for e in edges),
        "statements": counts,
    }


async def test_graph003_two_adapters_emit_the_same_email_one_entity(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    await run_job(deps, case_id, "emit_a")
    await run_job(deps, case_id, "emit_b")
    async with deps.db.session() as s:
        people = await queries.list_entities(s, case_id, schemata=["Person"])
        assert len(people) == 1
        statements = await queries.statements_of(s, people[0].id)
        logs = (await s.scalars(select(MergeLog).where(MergeLog.case_id == case_id))).all()
        account = await s.scalar(
            select(Entity).where(Entity.case_id == case_id, Entity.schema == "UserAccount")
        )
        assert account is not None
        owner_edges = (await s.scalars(select(Edge).where(Edge.entity_id == account.id))).all()
    # Statements from both adapters, each with its own provenance.
    assert {(st.prop, st.adapter) for st in statements} == {
        ("name", "emit_a"),
        ("email", "emit_a"),
        ("name", "emit_b"),
        ("email", "emit_b"),
    }
    assert all(st.run_id and st.evidence_sha256 for st in statements)
    assert [(log.actor, log.reason, log.kept_id) for log in logs] == [("system", "same email", people[0].id)]
    # The account's owner edge points at the surviving person, whichever emit it named.
    assert [(e.source_id, e.target_id) for e in owner_edges] == [(account.id, people[0].id)]


async def test_graph003_same_strong_identifier_across_schemata_auto_merges(db: Database) -> None:
    case_id = await make_case(db)
    lei = "5493001KJTIIGC8Y1R12"
    legal = await write(db, case_id, "LegalEntity", {"name": "Acme", "leiCode": lei}, adapter("gleif"))
    company = await write(db, case_id, "Company", {"name": "ACME LTD", "leiCode": lei}, adapter("registry"))
    other = await write(db, case_id, "Company", {"name": "Other", "leiCode": "529900T8BM49AURSDO55"})
    assert company == legal  # the write answers with the entity that carries it now
    kept = await get(db, legal)
    assert kept.schema == "Company" and kept.base_schema == "LegalEntity" and kept.merged_into is None
    async with db.session() as s:
        listed = await queries.list_entities(s, case_id)
        merged = await s.scalar(select(Entity).where(Entity.merged_into == legal))
    assert {e.id for e in listed} == {legal, other}
    assert merged is not None and merged.schema == "Company"

    # A Person and a Company never merge, whatever they share.
    await write(db, case_id, "Person", {"name": "Acme", "email": "info@acme.example"})
    await write(db, case_id, "Company", {"name": "Acme 2", "email": "info@acme.example"})
    async with db.session() as s:
        assert len(await queries.list_entities(s, case_id)) == 4


async def test_graph003_different_strong_identifiers_never_merge_on_email(db: Database) -> None:
    case_id = await make_case(db)
    a = await write(db, case_id, "Company", {"leiCode": "5493001KJTIIGC8Y1R12", "email": "x@group.example"})
    b = await write(db, case_id, "Company", {"leiCode": "529900T8BM49AURSDO55", "email": "x@group.example"})
    assert a != b
    async with db.session() as s:
        assert len(await resolution.list_suggestions(s, case_id)) == 0


async def test_graph004_merge_then_undo_restores_the_exact_previous_state(db: Database) -> None:
    case_id = await make_case(db)
    jane = await write(db, case_id, "Person", {"name": "Jane Doe", "nationality": "gb"})
    jd = await write(db, case_id, "Person", {"name": "J. Doe"})
    acme = await write(
        db, case_id, "Company", {"name": "Acme", "jurisdiction": "gb", "registrationNumber": "1"}
    )
    own = await write(db, case_id, "Ownership", {"owner": jd, "asset": acme})
    acct = await write(db, case_id, "UserAccount", {"service": "x", "username": "jd", "owner": jd})
    before = await snapshot(db, case_id)

    async with db.session() as s, s.begin():
        done = await resolution.merge(s, jane, jd)
    log_id = done.log.id
    async with db.session() as s:
        statements = await queries.statements_of(s, jane)
        hood = await queries.neighbourhood(s, case_id, jane, depth=1)
        edges = (await s.scalars(select(Edge).where(Edge.case_id == case_id))).all()
        assert [e.id for e in await queries.list_entities(s, case_id, schemata=["Person"])] == [jane]
        with pytest.raises(GraphError):
            await queries.neighbourhood(s, case_id, jd)
    assert {st.entity_id for st in statements} == {jane, jd}
    assert {n.entity.id for n in hood.nodes} == {jane, acme, acct}
    assert sorted((e.source_id, e.target_id, e.rel_entity_id) for e in edges) == sorted(
        [(jane, acme, own), (acct, jane, None)]
    )

    # A write aimed at the merged entity stays on it and shows on the kept one.
    async with db.session() as s, s.begin():
        written = await write_entity(
            s, case_id=case_id, schema="Person", props={"alias": "JD"}, source=OP, entity_id=jd
        )
    assert written.entity.id == jane
    async with db.session() as s:
        alias = await s.scalar(select(Statement).where(Statement.prop == "alias"))
        assert alias is not None and alias.entity_id == jd
        assert alias.id in {st.id for st in await queries.statements_of(s, jane)}
    before["statements"][jd] += 1

    async with db.session() as s, s.begin():
        await resolution.undo_merge(s, log_id)
    assert await snapshot(db, case_id) == before
    async with db.session() as s:
        log = await s.get(MergeLog, log_id)
        actions = (
            await s.scalars(
                select(AuditLog.action)
                .where(AuditLog.case_id == case_id, AuditLog.action.like("entity.%"))
                .order_by(AuditLog.id)
            )
        ).all()
        with pytest.raises(GraphError, match="already undone"):
            await resolution.undo_merge(s, log_id)
    assert log is not None and log.undone_at is not None
    assert actions == ["entity.merge", "entity.merge_undo"]


async def test_graph004_undone_auto_merge_stays_apart(db: Database) -> None:
    case_id = await make_case(db)
    lei = "5493001KJTIIGC8Y1R12"
    legal = await write(db, case_id, "LegalEntity", {"name": "Acme", "leiCode": lei})
    await write(db, case_id, "Company", {"name": "Acme Ltd", "leiCode": lei})
    async with db.session() as s, s.begin():
        (log,) = (await s.scalars(select(MergeLog))).all()
        await resolution.undo_merge(s, log.id)
    assert (await get(db, legal)).schema == "LegalEntity"
    # Seen again: the operator's undo holds.
    again = await write(db, case_id, "Company", {"name": "Acme Ltd", "leiCode": lei}, adapter("registry"))
    assert again != legal and (await get(db, again)).merged_into is None


async def test_graph004_manual_merge_rules(db: Database) -> None:
    case_a, case_b = await make_case(db), await make_case(db)
    person = await write(db, case_a, "Person", {"name": "A"})
    company = await write(db, case_a, "Company", {"name": "B"})
    elsewhere = await write(db, case_b, "Person", {"name": "C"})
    async with db.session() as s:
        with pytest.raises(GraphError, match="can't be merged with"):
            await resolution.merge(s, person, company)
        with pytest.raises(GraphError, match="different cases"):
            await resolution.merge(s, person, elsewhere)
        with pytest.raises(GraphError, match="already one"):
            await resolution.merge(s, person, person)


async def test_graph003_weak_matches_become_suggestions(db: Database) -> None:
    case_id = await make_case(db)
    a = await write(db, case_id, "Person", {"name": "Jane Doe", "birthDate": "1980-02-03"})
    b = await write(db, case_id, "Person", {"name": "jane  doe", "birthDate": "1980-02-03"})
    c = await write(db, case_id, "Person", {"name": "Jane Doe", "country": "gb"})
    d = await write(db, case_id, "Person", {"name": "Jane Doe", "country": "gb", "phone": "+447700900123"})
    await write(db, case_id, "Company", {"name": "Jane Doe", "country": "gb"})  # not a person
    await write(db, case_id, "Person", {"name": "Jane Doe"})  # a name alone suggests nothing
    async with db.session() as s:
        views = await resolution.list_suggestions(s, case_id)
    got = {(frozenset({v.a.id, v.b.id}), v.suggestion.reason, round(v.suggestion.score, 2)) for v in views}
    assert got == {
        (frozenset({a, b}), "same name and birth date", 0.9),
        (frozenset({c, d}), "same name and country", 0.6),
    }
    assert views[0].suggestion.score > views[1].suggestion.score  # best first

    first = next(v.suggestion.id for v in views if v.suggestion.score > 0.8)
    second = next(v.suggestion.id for v in views if v.suggestion.score < 0.8)
    async with db.session() as s, s.begin():
        await resolution.decide_suggestion(s, case_id, first, accept=True)
        await resolution.decide_suggestion(s, case_id, second, accept=False)
    assert (await get(db, b)).merged_into == a  # the older one is kept
    # Seen again after the operator said no: no new suggestion, no merge.
    await write(db, case_id, "Person", {"phone": "+447700900123"}, entity_id=c)
    async with db.session() as s:
        assert await resolution.list_suggestions(s, case_id) == []
        statuses = (await s.scalars(select(MergeSuggestion.status).order_by(MergeSuggestion.status))).all()
        with pytest.raises(GraphError, match="already accepted"):
            await resolution.decide_suggestion(s, case_id, first, accept=False)
    assert statuses == ["accepted", "rejected"]


async def test_graph004_split_moves_statements_with_provenance(db: Database) -> None:
    case_id = await make_case(db)
    jane = await write(db, case_id, "Person", {"name": "Jane Doe", "email": "jane@example.com"}, adapter("a"))
    await write(db, case_id, "Person", {"email": "jane@example.com"}, adapter("b"), entity_id=jane)
    async with db.session() as s:
        from_b = await s.scalar(select(Statement).where(Statement.adapter == "b"))
    assert from_b is not None

    async with db.session() as s, s.begin():
        new = await resolution.split(s, jane, [from_b.id])
    async with db.session() as s:
        moved = await queries.statements_of(s, new.id)
        kept = await queries.statements_of(s, jane)
        original = await s.get(Statement, from_b.id)
    assert [(st.prop, st.value, st.adapter, st.first_seen) for st in moved] == [
        ("email", "jane@example.com", "b", from_b.first_seen)
    ]
    assert {(st.prop, st.adapter) for st in kept} == {("name", "a"), ("email", "a")}
    assert original is not None and original.retracted_at is not None
    assert new.caption == "jane@example.com"

    # Both still state the email, but the operator split them: no auto-merge.
    await write(db, case_id, "Person", {"email": "jane@example.com"}, adapter("c"), entity_id=new.id)
    assert (await get(db, new.id)).merged_into is None

    async with db.session() as s:
        everything = [st.id for st in await queries.statements_of(s, jane)]
        with pytest.raises(GraphError, match="at least one"):
            await resolution.split(s, jane, everything)
        with pytest.raises(GraphError, match="not a statement of this entity"):
            await resolution.split(s, jane, [moved[0].id])


async def test_graph004_chained_merges_and_undo_in_any_order(db: Database) -> None:
    case_id = await make_case(db)
    a = await write(db, case_id, "LegalEntity", {"name": "A"})
    b = await write(db, case_id, "Organization", {"name": "B"})
    c = await write(db, case_id, "Company", {"name": "C"})
    async with db.session() as s, s.begin():
        first = (await resolution.merge(s, b, c)).log.id
        await resolution.merge(s, a, b)
    assert (await get(db, a)).schema == "Company"
    async with db.session() as s:
        assert {st.entity_id for st in await queries.statements_of(s, a)} == {a, b, c}
        history = await resolution.merges_of(s, a)
    assert [merged.id for _, merged in history] == [b, c]
    async with db.session() as s, s.begin():
        await resolution.undo_merge(s, first)  # the older one first
    assert (await get(db, a)).schema == "Organization" and (await get(db, c)).merged_into is None


async def test_graph004_split_off_strong_identifier_takes_its_fingerprint(db: Database) -> None:
    case_id = await make_case(db)
    lei = "5493001KJTIIGC8Y1R12"
    acme = await write(db, case_id, "LegalEntity", {"name": "Acme", "leiCode": lei})
    fingerprint = (await get(db, acme)).fingerprint
    async with db.session() as s, s.begin():
        st = await s.scalar(select(Statement).where(Statement.prop == "leiCode"))
        assert st is not None
        new = await resolution.split(s, acme, [st.id])
    assert (await get(db, new.id)).fingerprint == fingerprint
    assert (await get(db, acme)).fingerprint is None
    # The source states it again: it hashes to the original entity's ID and lands there, kept apart.
    again = await write(db, case_id, "LegalEntity", {"leiCode": lei}, adapter("gleif"))
    assert again == acme and (await get(db, acme)).fingerprint == fingerprint
    assert (await get(db, new.id)).merged_into is None


async def test_graph003_accepting_a_pair_merged_meanwhile_closes_the_suggestion(db: Database) -> None:
    case_id = await make_case(db)
    a = await write(db, case_id, "Person", {"name": "Jane Doe", "birthDate": "1980-02-03"})
    b = await write(db, case_id, "Person", {"name": "Jane Doe", "birthDate": "1980-02-03"})
    async with db.session() as s, s.begin():
        (view,) = await resolution.list_suggestions(s, case_id)
        await resolution.merge(s, a, b)
    async with db.session() as s, s.begin():
        with pytest.raises(GraphError, match="merged already"):
            await resolution.decide_suggestion(s, case_id, view.suggestion.id, accept=False)
    async with db.session() as s, s.begin():
        done = await resolution.decide_suggestion(s, case_id, view.suggestion.id, accept=True)
    assert done.status == "accepted"
    async with db.session() as s:
        assert len((await s.scalars(select(MergeLog))).all()) == 1
