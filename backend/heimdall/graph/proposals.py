"""The AI proposals queue (AI-001, AI-002): statements an `ai` adapter wrote with
`ai_status='proposed'`, waiting for the operator.

A proposal is one entity's open AI statements from one run, addressed as `<run_id>.<entity_id>`.
Accepting takes all of them or a chosen subset; the rest are rejected. An edited value is the
operator's statement, not the model's: the AI statement is rejected and the operator's value is
stated with the same evidence. Accepting a relationship (an entity-typed value) also accepts the
proposals of the entities it points to from the same run that nothing has made live yet, so an
accepted edge never ends at an entity the graph doesn't show; a link to an entity that is neither
live nor brought along (its proposal was rejected) is refused with 409. Every decision is audited (05 §3).
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from typing import Any

from sqlalchemy import func, select, tuple_, update
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.service import append as audit
from heimdall.graph.models import Entity, Statement
from heimdall.graph.props import caption
from heimdall.graph.resolution import resolve_entity
from heimdall.graph.service import (
    GraphError,
    Source,
    cluster_of,
    is_live,
    refresh_entity,
    roots_of,
    write_entity,
)

MAX_PROPOSALS = 500


@dataclass(frozen=True)
class Proposal:
    id: str
    run_id: str
    entity: Entity
    preview_caption: str  # the caption the entity would have with these statements accepted
    adapter: str | None
    created_at: datetime
    statements: list[Statement]
    targets: dict[str, str]  # entity-typed values: referenced entity ID → its (preview) caption


def proposal_id(run_id: str, entity_id: str) -> str:
    return f"{run_id}.{entity_id}"


def _split(pid: str) -> tuple[str, str]:
    run_id, sep, entity_id = pid.partition(".")
    if not sep or not run_id or not entity_id:
        raise GraphError("proposal not found", status=404)
    return run_id, entity_id


def _open() -> Any:
    return (Statement.origin == "ai") & (Statement.ai_status == "proposed") & Statement.retracted_at.is_(None)


async def _previews(session: AsyncSession, entity_ids: set[str]) -> dict[str, str]:
    """Captions as they would read with every open proposal accepted."""
    if not entity_ids:
        return {}
    entities = {
        e.id: e for e in (await session.scalars(select(Entity).where(Entity.id.in_(entity_ids)))).all()
    }
    rows = (
        await session.execute(
            select(Statement.entity_id, Statement.prop, Statement.value)
            .where(Statement.entity_id.in_(entity_ids), is_live() | _open())
            .order_by(Statement.id)
        )
    ).all()
    values: dict[str, list[tuple[str, str]]] = {}
    for entity_id, prop, value in rows:
        values.setdefault(entity_id, []).append((prop, value))
    return {eid: caption(e.schema, e.id, values.get(eid, [])) for eid, e in entities.items()}


async def list_proposals(
    session: AsyncSession, case_id: str, *, limit: int = MAX_PROPOSALS
) -> list[Proposal]:
    """Open proposals of a case, newest first. The newest `limit` groups are chosen in SQL, so
    only their statements are loaded."""
    newest = func.max(Statement.first_seen).label("newest")
    picked = (
        await session.execute(
            select(Statement.run_id, Statement.entity_id, newest)
            .where(Statement.case_id == case_id, _open(), Statement.run_id.is_not(None))
            .group_by(Statement.run_id, Statement.entity_id)
            .order_by(newest.desc(), Statement.entity_id)
            .limit(limit)
        )
    ).all()
    groups: dict[tuple[str, str], list[Statement]] = {(r, e): [] for r, e, _ in picked if r is not None}
    if not groups:
        return []
    statements = (
        await session.scalars(
            select(Statement)
            .where(
                Statement.case_id == case_id,
                _open(),
                tuple_(Statement.run_id, Statement.entity_id).in_(list(groups)),
            )
            .order_by(Statement.id)
        )
    ).all()
    for st in statements:
        groups[(str(st.run_id), st.entity_id)].append(st)
    ids = {eid for _, eid in groups} | {
        st.value for sts in groups.values() for st in sts if st.prop_type == "entity"
    }
    previews = await _previews(session, ids)
    entities = {e.id: e for e in (await session.scalars(select(Entity).where(Entity.id.in_(ids)))).all()}
    out: list[Proposal] = []
    for (run_id, entity_id), sts in groups.items():
        entity = entities[entity_id]
        sts.sort(key=lambda st: (st.prop, st.id))
        out.append(
            Proposal(
                id=proposal_id(run_id, entity_id),
                run_id=run_id,
                entity=entity,
                preview_caption=previews.get(entity_id, entity.caption),
                adapter=sts[0].adapter,
                created_at=min(st.first_seen for st in sts),
                statements=sts,
                targets={
                    st.value: previews.get(st.value, st.value) for st in sts if st.prop_type == "entity"
                },
            )
        )
    return out


async def _group(session: AsyncSession, run_id: str, entity_id: str) -> list[Statement]:
    return list(
        (
            await session.scalars(
                select(Statement)
                .where(Statement.run_id == run_id, Statement.entity_id == entity_id, _open())
                .order_by(Statement.id)
                .with_for_update()
            )
        ).all()
    )


async def _set_status(session: AsyncSession, ids: Sequence[int], status: str) -> None:
    if ids:
        await session.execute(update(Statement).where(Statement.id.in_(ids)).values(ai_status=status))


async def live_entities(session: AsyncSession, entity_ids: set[str]) -> set[str]:
    """Which of these entities the graph shows: those whose root (after merges) has a live
    statement on it or on anything merged into it."""
    shown: set[str] = set()
    for entity_id, root in (await roots_of(session, entity_ids)).items():
        members = await cluster_of(session, root)
        if await session.scalar(
            select(Statement.id).where(Statement.entity_id.in_(members), is_live()).limit(1)
        ):
            shown.add(entity_id)
    return shown


async def accept(
    session: AsyncSession,
    pid: str,
    *,
    statement_ids: Sequence[int] | None = None,
    edits: Mapping[int, str] | None = None,
    actor: str = "operator",
) -> Entity:
    """Accept the proposal, or the chosen statements of it with the operator's edits; the rest of
    it is rejected. Returns the entity."""
    run_id, entity_id = _split(pid)
    group = await _group(session, run_id, entity_id)
    if not group:
        raise GraphError("proposal not found", status=404)
    by_id = {st.id: st for st in group}
    chosen = list(by_id) if statement_ids is None else list(dict.fromkeys(statement_ids))
    if unknown := [i for i in chosen if i not in by_id]:
        raise GraphError(f"not open statements of this proposal: {', '.join(map(str, unknown))}", status=422)
    edits = dict(edits or {})
    if stray := [i for i in edits if i not in chosen]:
        raise GraphError(f"edits for statements not chosen: {', '.join(map(str, stray))}", status=422)
    if linked := [i for i in edits if by_id[i].prop_type == "entity"]:
        raise GraphError(f"links can't be edited, only accepted or left out: {linked}", status=422)
    if blank := [i for i, v in edits.items() if not v.strip()]:
        raise GraphError(
            f"an edited value can't be empty; untick the line to leave it out: {blank}", status=422
        )
    edits = {i: v.strip() for i, v in edits.items() if v.strip() != by_id[i].value}

    accepted = [i for i in chosen if i not in edits]
    rejected = [i for i in by_id if i not in accepted]
    await _set_status(session, accepted, "accepted")
    await _set_status(session, rejected, "rejected")
    entity = await refresh_entity(session, entity_id)
    member = await session.get(Entity, entity_id)
    assert member is not None
    for statement_id, value in edits.items():
        st = by_id[statement_id]
        source = Source(origin="operator", actor=actor, evidence_sha256=st.evidence_sha256, confidence=1.0)
        await write_entity(
            session,
            case_id=entity.case_id,
            schema=member.schema,
            props={st.prop: [value]},
            source=source,
            entity_id=entity_id,
        )

    # Bring along the entities the accepted links point at (same run, nothing live yet).
    also: list[str] = []
    pending = [by_id[i].value for i in accepted if by_id[i].prop_type == "entity"]
    seen = {entity_id}
    while pending:
        target = pending.pop()
        if target in seen:
            continue
        seen.add(target)
        if await live_entities(session, {target}):
            continue
        linked_group = await _group(session, run_id, target)
        if not linked_group:
            # Rejected, or never proposed by this run: the edge would end at an entity the graph
            # doesn't show. Nothing is written (the request's transaction rolls back).
            name = (await _previews(session, {target})).get(target) or target
            raise GraphError(
                f"this links to {name}, which isn't in the graph and has no open proposal from this "
                "extraction; untick the link to accept the rest",
                status=409,
            )
        await _set_status(session, [st.id for st in linked_group], "accepted")
        also.append(target)
        pending += [st.value for st in linked_group if st.prop_type == "entity"]

    await audit(
        session,
        actor=actor,
        action="ai_proposal.accept",
        case_id=entity.case_id,
        subject_type="entity",
        subject_id=entity_id,
        details={
            "run_id": run_id,
            "accepted": len(accepted),
            "edited": len(edits),
            "rejected": len(rejected) - len(edits),
            "also_accepted": also,
        },
    )
    # Accepted statements now count, so entity resolution (GRAPH-003) runs on them.
    for target in also:
        await resolve_entity(session, target)
    return await resolve_entity(session, entity_id)


async def reject(session: AsyncSession, pid: str, *, actor: str = "operator") -> int:
    """Turn the whole proposal down. Its statements stay on record as rejected. Returns how many."""
    run_id, entity_id = _split(pid)
    group = await _group(session, run_id, entity_id)
    if not group:
        raise GraphError("proposal not found", status=404)
    await _set_status(session, [st.id for st in group], "rejected")
    await audit(
        session,
        actor=actor,
        action="ai_proposal.reject",
        case_id=group[0].case_id,
        subject_type="entity",
        subject_id=entity_id,
        details={"run_id": run_id, "rejected": len(group)},
    )
    return len(group)
