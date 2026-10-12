"""`ctx.read_case` for `ai` adapters (AI-003, AI-004; ADR-0025): a case's current findings, read
the way the graph view reads them, so a summary or a suggestion only ever sees what the operator
sees. AI proposals and retracted values are left out (AI-001); merged entities show on the entity
they were merged into (GRAPH-004).
"""

from __future__ import annotations

import json
from typing import Any

from sqlalchemy import func, select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.base import (
    CaseFindings,
    FindingEntity,
    FindingNote,
    FindingStatement,
    PivotOption,
)
from heimdall.adapters.registry import Registry
from heimdall.cases.models import Case, Note
from heimdall.core.errors import InvalidInput
from heimdall.graph.models import Entity
from heimdall.graph.queries import count_entities, list_entities, statements_of
from heimdall.graph.service import roots_of
from heimdall.jobs.models import AdapterRun, Job
from heimdall.jobs.pivots import pivots_for

MAX_VALUE = 500  # characters of one value; longer values are cut


async def read_case(
    session: AsyncSession,
    registry: Registry,
    case_id: str,
    *,
    max_entities: int,
    max_statements: int,
    max_notes: int,
    note_chars: int,
    pivots: bool,
) -> CaseFindings:
    case = await session.get(Case, case_id)
    if case is None:
        raise InvalidInput("case not found")
    entities = await list_entities(session, case_id, limit=max_entities)
    total = len(entities)
    if total == max_entities:
        total = await count_entities(session, case_id)
    found: list[FindingEntity] = []
    targets: set[str] = set()
    for entity in entities:
        live = [st for st in await statements_of(session, entity.id) if st.ai_status in (None, "accepted")]
        live.sort(key=lambda st: (st.prop_type == "entity", st.prop, -st.last_seen.timestamp(), st.id))
        kept = live[:max_statements]
        targets.update(st.value for st in kept if st.prop_type == "entity")
        found.append(
            FindingEntity(
                id=entity.id,
                entity_schema=entity.schema,
                caption=entity.caption,
                statements=[
                    FindingStatement(
                        id=st.id,
                        prop=st.prop,
                        prop_type=st.prop_type,
                        value=st.value[:MAX_VALUE],
                        origin=st.origin,
                        adapter=st.adapter,
                        evidence_sha256=st.evidence_sha256,
                        quote=(st.ai_meta or {}).get("quote") if st.origin == "ai" else None,
                        last_seen=st.last_seen,
                    )
                    for st in kept
                ],
                statements_total=len(live),
            )
        )
    captions = await _captions(session, targets)
    for fe in found:
        for st in fe.statements:
            if st.prop_type == "entity":
                st.target_caption = captions.get(st.value)

    notes = list(
        (
            await session.scalars(
                select(Note)
                .where(Note.case_id == case_id, func.length(func.trim(Note.body_md)) > 0)
                .order_by(Note.updated_at.desc(), Note.id)
                .limit(max_notes)
            )
        ).all()
    )
    notes_total = await session.scalar(
        select(func.count())
        .select_from(Note)
        .where(Note.case_id == case_id, func.length(func.trim(Note.body_md)) > 0)
    )
    options = await _options(session, registry, case, entities) if pivots else []
    return CaseFindings(
        case_id=case_id,
        title=case.title,
        brief=case.description,
        entities=found,
        entities_total=total,
        notes=[
            FindingNote(
                id=n.id,
                entity_id=n.entity_id,
                text=n.body_md.strip()[:note_chars],
                truncated=len(n.body_md.strip()) > note_chars,
                updated_at=n.updated_at,
            )
            for n in notes
        ],
        notes_total=notes_total or 0,
        pivots=options,
    )


async def _captions(session: AsyncSession, ids: set[str]) -> dict[str, str]:
    """Entity ID → the caption of the entity it resolves to (a merged one shows its root)."""
    if not ids:
        return {}
    roots = await roots_of(session, ids)
    rows = await session.execute(select(Entity.id, Entity.caption).where(Entity.id.in_(set(roots.values()))))
    by_id = {row.id: row.caption for row in rows}
    return {i: by_id.get(root, "") for i, root in roots.items()}


async def _options(
    session: AsyncSession, registry: Registry, case: Case, entities: list[Entity]
) -> list[PivotOption]:
    """Every enabled pivot from the entities that hasn't run in the case yet. A run that failed
    doesn't count as run; one queued, running or finished does."""
    options: dict[tuple[str, str], PivotOption] = {}
    for entity in entities:
        for p in await pivots_for(session, registry, entity):
            if not p.enabled or (p.noisy and not case.noisy_actions):
                continue
            key = (p.adapter, _canonical(p.input))
            if key not in options:
                options[key] = PivotOption(
                    adapter=p.adapter,
                    title=p.title,
                    kind=p.kind,
                    value=p.value,
                    input=p.input,
                    entity_id=entity.id,
                    noisy=p.noisy,
                )
    if not options:
        return []
    ran = await session.execute(
        select(AdapterRun.adapter, AdapterRun.input)
        .join(Job, Job.id == AdapterRun.job_id)
        .where(
            Job.case_id == case.id,
            AdapterRun.adapter.in_({a for a, _ in options}),
            AdapterRun.status != "failed",
        )
    )
    done = [(row.adapter, row.input) for row in ran]
    return [
        opt
        for opt in options.values()
        if not any(a == opt.adapter and covers(inp, opt.input) for a, inp in done)
    ]


def covers(run_input: dict[str, Any], wanted: dict[str, Any]) -> bool:
    """A run took this input: every field of `wanted` has the same value in the run's input."""
    return all(run_input.get(k) == v for k, v in wanted.items())


def _canonical(value: dict[str, Any]) -> str:
    return json.dumps(value, sort_keys=True, separators=(",", ":"))
