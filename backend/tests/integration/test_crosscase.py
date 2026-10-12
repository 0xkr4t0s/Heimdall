"""Cross-case matching (08 §3 Graph, GRAPH-006)."""

from __future__ import annotations

from sqlalchemy import select, update

from heimdall.cases.models import Case
from heimdall.core.db import Database
from heimdall.graph import resolution
from heimdall.graph.crosscase import cross_case_matches
from heimdall.graph.models import Statement
from heimdall.graph.queries import statements_of
from heimdall.graph.service import Source, retract_statement, write_entity
from tests.integration.helpers import make_case
from tests.integration.test_resolution import get, write

AI = Source(
    origin="ai", actor="adapter:ai_extract", adapter="ai_extract", confidence=0.7, ai_status="proposed"
)


async def matches(
    db: Database, case_id: str, entity_id: str | None = None
) -> list[tuple[str, str, str, str]]:
    async with db.session() as s:
        found = await cross_case_matches(s, case_id, entity_id=entity_id)
        titles = {c.id: c.title for c in (await s.scalars(select(Case))).all()}
    return [(m.entity.id, m.other.id, titles[m.other.case_id], m.reason) for m in found.items]


async def test_graph006_same_strong_identifier_links_both_cases(db: Database) -> None:
    a, b = await make_case(db, "Harbour fire"), await make_case(db, "Grain fraud")
    lei = "5493001KJTIIGC8Y1R12"
    acme_a = await write(db, a, "LegalEntity", {"name": "Acme", "leiCode": lei})
    acme_b = await write(db, b, "Company", {"name": "ACME LTD", "leiCode": lei})
    await write(db, b, "Company", {"name": "Other", "leiCode": "529900T8BM49AURSDO55"})
    tug_a = await write(db, a, "Vessel", {"name": "Grain Runner", "imoNumber": "IMO 9074729"})
    tug_b = await write(db, b, "Vessel", {"name": "Runner", "imoNumber": "9074729"})

    assert await matches(db, a) == [
        (acme_a, acme_b, "Grain fraud", "same strong identifier"),
        (tug_a, tug_b, "Grain fraud", "same strong identifier"),
    ]
    assert await matches(db, b, acme_b) == [(acme_b, acme_a, "Harbour fire", "same strong identifier")]
    # The entities stay apart: each case keeps its own.
    assert acme_a != acme_b


async def test_graph006_email_links_people_and_organisations_only(db: Database) -> None:
    a, b, c = await make_case(db, "A"), await make_case(db, "B"), await make_case(db, "C")
    jane_a = await write(db, a, "Person", {"name": "Jane", "email": "jane@example.com"})
    jane_b = await write(db, b, "Person", {"name": "J. Doe", "email": "JANE@example.com"})
    # A Person and a Company never match, whatever they share.
    await write(db, c, "Company", {"name": "Jane Ltd", "email": "jane@example.com"})
    # Different strong identifiers never match on a shared email.
    x = await write(db, a, "Company", {"leiCode": "5493001KJTIIGC8Y1R12", "email": "x@group.example"})
    await write(db, b, "Company", {"leiCode": "529900T8BM49AURSDO55", "email": "x@group.example"})
    # Email is not a strong identifier for an account.
    await write(db, a, "UserAccount", {"service": "x", "username": "jd", "email": "jd@example.com"})
    await write(db, b, "UserAccount", {"service": "y", "username": "jd", "email": "jd@example.com"})

    assert await matches(db, a) == [(jane_a, jane_b, "B", "same email")]
    assert await matches(db, a, x) == []


async def test_graph006_ai_proposals_and_retracted_values_match_nothing(db: Database) -> None:
    a, b = await make_case(db, "A"), await make_case(db, "B")
    await write(db, a, "Vessel", {"name": "Grain Runner", "imoNumber": "9074729"})
    async with db.session() as s, s.begin():
        await write_entity(s, case_id=b, schema="Vessel", props={"imoNumber": "9074729"}, source=AI)
        await write_entity(s, case_id=b, schema="Person", props={"email": "p@example.com"}, source=AI)
    await write(db, a, "Person", {"name": "P", "email": "p@example.com"})
    assert await matches(db, a) == []

    other = await write(db, b, "Person", {"name": "Q", "email": "q@example.com"})
    q = await write(db, a, "Person", {"name": "Q", "email": "q@example.com"})
    assert await matches(db, a, q) == [(q, other, "B", "same email")]
    async with db.session() as s, s.begin():
        for st in await statements_of(s, other):
            if st.prop == "email":
                await retract_statement(s, st.id)
    assert await matches(db, a, q) == []


async def test_graph006_a_merged_cluster_matches_as_its_root(db: Database) -> None:
    a, b = await make_case(db, "A"), await make_case(db, "B")
    jane = await write(db, a, "Person", {"name": "Jane Doe"})
    jd = await write(db, a, "Person", {"name": "J. Doe", "email": "jd@example.com"})
    async with db.session() as s, s.begin():
        await resolution.merge(s, jane, jd)
    elsewhere = await write(db, b, "Person", {"name": "JD", "email": "jd@example.com"})

    assert await matches(db, a) == [(jane, elsewhere, "B", "same email")]
    # Asked about the merged member, the answer is about its root.
    assert await matches(db, a, jd) == [(jane, elsewhere, "B", "same email")]
    assert await matches(db, b) == [(elsewhere, jane, "A", "same email")]


async def test_graph006_a_retracted_or_proposed_strong_identifier_matches_nothing(db: Database) -> None:
    a, b = await make_case(db, "A"), await make_case(db, "B")
    lei = "5493001KJTIIGC8Y1R12"
    acme_a = await write(db, a, "Company", {"name": "Acme", "leiCode": lei})
    acme_b = await write(db, b, "Company", {"name": "Acme", "leiCode": lei})
    assert await matches(db, a, acme_a) == [(acme_a, acme_b, "B", "same strong identifier")]
    async with db.session() as s, s.begin():
        for st in await statements_of(s, acme_a):
            if st.prop == "leiCode":
                await retract_statement(s, st.id)
    assert await matches(db, a, acme_a) == []
    assert (await get(db, acme_a)).fingerprint is None

    # A vessel whose name is live but whose IMO is still an AI proposal.
    await write(db, a, "Vessel", {"name": "Grain Runner", "imoNumber": "9074729"})
    async with db.session() as s, s.begin():
        tug = (
            await write_entity(
                s, case_id=b, schema="Vessel", props={"name": "Runner", "imoNumber": "9074729"}, source=AI
            )
        ).entity.id
        await s.execute(
            update(Statement)
            .where(Statement.entity_id == tug, Statement.prop == "name")
            .values(ai_status="accepted")
        )
    assert await matches(db, b, tug) == []
    # Once the IMO is stated live, the vessel matches.
    await write(db, b, "Vessel", {"imoNumber": "9074729"})
    assert [m[2:] for m in await matches(db, b, tug)] == [("A", "same strong identifier")]


async def test_graph006_the_cap_applies_after_filtering_and_says_so(db: Database) -> None:
    a, b = await make_case(db, "A"), await make_case(db, "B")
    for n in range(5):  # accounts never match on email, so they take no room
        await write(
            db, a, "UserAccount", {"service": "x", "username": f"u{n}", "email": "shared@example.com"}
        )
        await write(
            db, b, "UserAccount", {"service": "y", "username": f"u{n}", "email": "shared@example.com"}
        )
    jane_a = await write(db, a, "Person", {"name": "Jane", "email": "jane@example.com"})
    jane_b = await write(db, b, "Person", {"name": "Jane", "email": "jane@example.com"})
    async with db.session() as s:
        found = await cross_case_matches(s, a, limit=1)
    assert [(m.entity.id, m.other.id) for m in found.items] == [(jane_a, jane_b)] and not found.truncated

    await write(db, a, "Vessel", {"name": "Tug", "imoNumber": "9074729"})
    await write(db, b, "Vessel", {"name": "Tug", "imoNumber": "9074729"})
    async with db.session() as s:
        found = await cross_case_matches(s, a, limit=1)
    assert [m.entity.caption for m in found.items] == ["Jane"] and found.truncated
