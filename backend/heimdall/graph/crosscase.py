"""Cross-case matching (03 §3, §4, GRAPH-006): entities of one case that are the same thing as an entity
of another case.

The rules are entity resolution's strong matches (GRAPH-003), applied across cases: the same 03 §3
fingerprint, or, for people and organisations, the same email unless their strong identifiers
differ. Cases never share rows, so a match is a link, never a merge: it is computed on each read
from the indexed fingerprint and `value_norm`, and nothing is stored. Merged clusters count as one
entity on each side (any member's fingerprint or email matches; the root is reported). Only live
values count: the stored fingerprint follows the entity's live strong identifier (`service.
recompute_fingerprint`), so one that was retracted, split off or is only an AI proposal matches
nothing (AI-001).
"""

from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass

from sqlalchemy import ColumnElement, and_, select
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import aliased

from heimdall.graph.model import model
from heimdall.graph.models import Entity, Statement
from heimdall.graph.service import cluster_of, clusters_of, compatible, is_live, root_of, roots_of

STRONG = "same strong identifier"
EMAIL = "same email"
MAX_MATCHES = 500  # per answer, after filtering; `truncated` says more were left out

# Email is a strong identifier only for people and organisations (GRAPH-003).
_EMAIL_SCHEMATA = sorted(name for name, schema in model.schemata.items() if schema.is_a("LegalEntity"))


@dataclass(frozen=True)
class CrossCaseMatch:
    entity: Entity  # the root in the case asked about
    other: Entity  # the root in the other case
    reason: str


@dataclass(frozen=True)
class CrossCaseMatches:
    items: list[CrossCaseMatch]  # by caption, then the other case and entity
    truncated: bool


async def _members(session: AsyncSession, entity_id: str | None) -> list[str] | None:
    """The entities whose matches count: one entity's cluster, or `None` for the whole case."""
    if entity_id is None:
        return None
    return await cluster_of(session, await root_of(session, entity_id))


async def _by_fingerprint(
    session: AsyncSession, case_id: str, members: list[str] | None
) -> list[tuple[str, str]]:
    mine, theirs = aliased(Entity), aliased(Entity)
    stmt = (
        select(mine.id, theirs.id)
        .join(theirs, and_(theirs.fingerprint == mine.fingerprint, theirs.case_id != mine.case_id))
        .where(mine.case_id == case_id, mine.fingerprint.is_not(None))
        .order_by(mine.id, theirs.id)
    )
    if members is not None:
        stmt = stmt.where(mine.id.in_(members))
    return [(a, b) for a, b in (await session.execute(stmt)).all()]


def _live(st: type[Statement]) -> tuple[ColumnElement[bool], ...]:
    return (st.retracted_at.is_(None), st.ai_status.is_(None) | (st.ai_status == "accepted"))


async def _by_email(session: AsyncSession, case_id: str, members: list[str] | None) -> list[tuple[str, str]]:
    mine, theirs = aliased(Statement), aliased(Statement)
    mine_e, theirs_e = aliased(Entity), aliased(Entity)
    stmt = (
        select(mine.entity_id, theirs.entity_id)
        .join(mine_e, mine_e.id == mine.entity_id)
        .join(
            theirs,
            and_(
                theirs.prop == "email", theirs.value_norm == mine.value_norm, theirs.case_id != mine.case_id
            ),
        )
        .join(theirs_e, theirs_e.id == theirs.entity_id)
        .where(
            mine.case_id == case_id,
            mine.prop == "email",
            mine.value_norm.is_not(None),
            mine_e.schema.in_(_EMAIL_SCHEMATA),
            theirs_e.schema.in_(_EMAIL_SCHEMATA),
            *_live(mine),
            *_live(theirs),
        )
        .distinct()
        .order_by(mine.entity_id, theirs.entity_id)
    )
    if members is not None:
        stmt = stmt.where(mine.entity_id.in_(members))
    return [(a, b) for a, b in (await session.execute(stmt)).all()]


async def cross_case_matches(
    session: AsyncSession, case_id: str, *, entity_id: str | None = None, limit: int = MAX_MATCHES
) -> CrossCaseMatches:
    """Entities of `case_id` (or just `entity_id`'s cluster) that match an entity of another case,
    with the other entity and the reason, ordered by caption; at most `limit` of them."""
    members = await _members(session, entity_id)
    pairs: dict[tuple[str, str], str] = {}
    strong = await _by_fingerprint(session, case_id, members)
    email = await _by_email(session, case_id, members)
    roots = await roots_of(session, [i for pair in (*strong, *email) for i in pair])
    for a, b in strong:
        pairs.setdefault((roots[a], roots[b]), STRONG)
    for a, b in email:
        pairs.setdefault((roots[a], roots[b]), EMAIL)
    if not pairs:
        return CrossCaseMatches(items=[], truncated=False)

    ids = {i for pair in pairs for i in pair}
    entities = {e.id: e for e in (await session.scalars(select(Entity).where(Entity.id.in_(ids)))).all()}
    clusters = await clusters_of(session, ids)
    live = await _live_ids(session, [m for cluster in clusters.values() for m in cluster])
    fingerprints = await _fingerprints(session, clusters)

    out: list[CrossCaseMatch] = []
    for (a, b), reason in pairs.items():
        mine, other = entities[a], entities[b]
        if not (live & set(clusters[a]) and live & set(clusters[b])):
            continue  # only AI proposals so far (AI-001)
        if compatible(mine.schema, other.schema) is None:
            continue
        if reason == EMAIL:
            if not model[mine.schema].is_a("LegalEntity"):
                continue  # email is strong only for people and organisations
            if fingerprints[a] and fingerprints[b] and not fingerprints[a] & fingerprints[b]:
                continue  # different strong identifiers: two things that share a mailbox
        out.append(CrossCaseMatch(mine, other, reason))
    out.sort(key=lambda m: (m.entity.caption.casefold(), m.entity.id, m.other.case_id, m.other.id))
    return CrossCaseMatches(items=out[:limit], truncated=len(out) > limit)


async def _live_ids(session: AsyncSession, ids: list[str]) -> set[str]:
    rows = await session.scalars(
        select(Statement.entity_id).where(Statement.entity_id.in_(ids), is_live()).distinct()
    )
    return set(rows.all())


async def _fingerprints(session: AsyncSession, clusters: dict[str, list[str]]) -> dict[str, set[str]]:
    members = {m: root for root, cluster in clusters.items() for m in cluster}
    out: dict[str, set[str]] = defaultdict(set)
    rows = await session.execute(
        select(Entity.id, Entity.fingerprint).where(Entity.id.in_(members), Entity.fingerprint.is_not(None))
    )
    for eid, fp in rows.all():
        if fp:
            out[members[eid]].add(fp)
    return {root: out[root] for root in clusters}
