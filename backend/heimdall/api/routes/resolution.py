"""Entity resolution (07 §2, GRAPH-003/004): merge suggestions, manual merge, split and undo; and
cross-case matches (GRAPH-006)."""

from __future__ import annotations

from datetime import datetime
from typing import Annotated

from fastapi import APIRouter, Query
from pydantic import BaseModel, ConfigDict, Field
from sqlalchemy import select

from heimdall.api.deps import DbSession, RequireOperator
from heimdall.api.problems import Problem
from heimdall.api.routes.graph import EntityDetail, EntityOut, entity_detail
from heimdall.cases.models import Case
from heimdall.graph import crosscase, queries, resolution
from heimdall.graph.models import Entity, MergeLog
from heimdall.graph.service import GraphError

router = APIRouter(tags=["graph"], dependencies=[RequireOperator])


class EntityRef(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    schema_: str = Field(alias="schema", serialization_alias="schema")
    caption: str


def _ref(entity: Entity) -> EntityRef:
    return EntityRef.model_validate({"id": entity.id, "schema": entity.schema, "caption": entity.caption})


class SuggestionOut(BaseModel):
    id: str
    case_id: str
    reason: str
    score: float
    status: str
    entity_a: EntityRef
    entity_b: EntityRef
    created_at: datetime


class SuggestionList(BaseModel):
    items: list[SuggestionOut]


class MergeOut(BaseModel):
    id: str
    case_id: str
    kept_id: str
    merged: EntityRef
    actor: str = Field(description="operator, or system for a strong-identifier auto-merge")
    reason: str
    ts: datetime
    undone_at: datetime | None


class MergeList(BaseModel):
    items: list[MergeOut]


class MergeIn(BaseModel):
    keep: str = Field(max_length=80, description="The entity that stays")
    merge: list[Annotated[str, Field(max_length=80)]] = Field(min_length=1, max_length=50)


class CrossCaseLink(BaseModel):
    entity: EntityRef = Field(description="The matching entity in the other case")
    case_id: str
    case_title: str
    reason: str = Field(description="same strong identifier, or same email (people and organisations)")


class CrossCaseLinks(BaseModel):
    items: list[CrossCaseLink]
    truncated: bool = Field(description="More matches than the answer holds")


class CrossCaseEntity(BaseModel):
    entity: EntityRef
    matches: list[CrossCaseLink]


class CrossCaseList(BaseModel):
    items: list[CrossCaseEntity]
    truncated: bool = Field(description="More matches than the answer holds")


class SplitIn(BaseModel):
    statement_ids: list[int] = Field(min_length=1, max_length=500)


def _merge_out(log: MergeLog, merged: Entity) -> MergeOut:
    return MergeOut(
        id=log.id,
        case_id=log.case_id,
        kept_id=log.kept_id,
        merged=_ref(merged),
        actor=log.actor,
        reason=log.reason,
        ts=log.ts,
        undone_at=log.undone_at,
    )


@router.get("/cases/{case_id}/merge-suggestions", response_model=SuggestionList, response_model_by_alias=True)
async def list_merge_suggestions(
    case_id: str, s: DbSession, limit: Annotated[int, Query(ge=1, le=1000)] = 200
) -> SuggestionList:
    """Open suggestions of entities that may be one thing, best first (GRAPH-003)."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    views = await resolution.list_suggestions(s, case_id, limit=limit)
    return SuggestionList(
        items=[
            SuggestionOut(
                id=v.suggestion.id,
                case_id=v.suggestion.case_id,
                reason=v.suggestion.reason,
                score=v.suggestion.score,
                status=v.suggestion.status,
                entity_a=_ref(v.a),
                entity_b=_ref(v.b),
                created_at=v.suggestion.created_at,
            )
            for v in views
        ]
    )


async def _decide(case_id: str, suggestion_id: str, s: DbSession, *, accept: bool) -> None:
    try:
        await resolution.decide_suggestion(s, case_id, suggestion_id, accept=accept)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc


@router.post("/cases/{case_id}/merge-suggestions/{suggestion_id}/accept", status_code=204)
async def accept_merge_suggestion(case_id: str, suggestion_id: str, s: DbSession) -> None:
    """Merge the two entities; the older one is kept."""
    await _decide(case_id, suggestion_id, s, accept=True)


@router.post("/cases/{case_id}/merge-suggestions/{suggestion_id}/reject", status_code=204)
async def reject_merge_suggestion(case_id: str, suggestion_id: str, s: DbSession) -> None:
    """Keep the two apart: neither suggestions nor auto-merge pair them again."""
    await _decide(case_id, suggestion_id, s, accept=False)


@router.post("/entities/merge", response_model=EntityDetail, response_model_by_alias=True)
async def merge_entities(body: MergeIn, s: DbSession) -> EntityDetail:
    """Merge entities into `keep` (GRAPH-004). All statements stay; each merge is logged and can be
    undone. The schemata must be compatible (a Company can join a LegalEntity, not a Person)."""
    try:
        kept = await queries.get_entity(s, body.keep)
        for other in dict.fromkeys(body.merge):
            kept = (await resolution.merge(s, kept.id, other)).kept
        return await entity_detail(s, kept)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc


@router.post(
    "/entities/{entity_id}/split", response_model=EntityOut, status_code=201, response_model_by_alias=True
)
async def split_entity(entity_id: str, body: SplitIn, s: DbSession) -> EntityOut:
    """Move the chosen statements to a new entity. The originals are retracted and stay on record."""
    try:
        await queries.get_entity(s, entity_id)
        new = await resolution.split(s, entity_id, body.statement_ids)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc
    return EntityOut.model_validate(
        {
            "id": new.id,
            "case_id": new.case_id,
            "schema": new.schema,
            "caption": new.caption,
            "fingerprint": new.fingerprint,
            "merged_into": new.merged_into,
            "created_at": new.created_at,
            "updated_at": new.updated_at,
        }
    )


@router.get("/entities/{entity_id}/merges", response_model=MergeList, response_model_by_alias=True)
async def list_merges(entity_id: str, s: DbSession) -> MergeList:
    """The merge log of the entity and everything merged into it, newest first, undone ones included."""
    try:
        await queries.get_entity(s, entity_id)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc
    return MergeList(
        items=[_merge_out(log, merged) for log, merged in await resolution.merges_of(s, entity_id)]
    )


@router.post("/merges/{merge_id}/undo", response_model=MergeOut, response_model_by_alias=True)
async def undo_merge(merge_id: str, s: DbSession) -> MergeOut:
    """Undo a merge: the merged entity stands on its own again, exactly as before, and the two are
    kept apart from then on."""
    try:
        log = await resolution.undo_merge(s, merge_id)
        merged = await queries.get_entity(s, log.merged_id)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc
    return _merge_out(log, merged)


async def _links(s: DbSession, matches: list[crosscase.CrossCaseMatch]) -> list[tuple[str, CrossCaseLink]]:
    """Each match as (the entity asked about, the link), with the other case's title."""
    cases = {m.other.case_id for m in matches}
    titles = dict((await s.execute(select(Case.id, Case.title).where(Case.id.in_(cases)))).all())
    return [
        (
            m.entity.id,
            CrossCaseLink(
                entity=_ref(m.other),
                case_id=m.other.case_id,
                case_title=titles[m.other.case_id],
                reason=m.reason,
            ),
        )
        for m in matches
    ]


@router.get("/cases/{case_id}/cross-case-matches", response_model=CrossCaseList, response_model_by_alias=True)
async def list_cross_case_matches(case_id: str, s: DbSession) -> CrossCaseList:
    """Entities of the case that are also in other cases (GRAPH-006), by caption, each with the
    matching entities and their cases. Computed on each call."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    grouped: dict[str, CrossCaseEntity] = {}
    found = await crosscase.cross_case_matches(s, case_id)
    entities = {m.entity.id: m.entity for m in found.items}
    for entity_id, link in await _links(s, found.items):
        item = grouped.setdefault(entity_id, CrossCaseEntity(entity=_ref(entities[entity_id]), matches=[]))
        item.matches.append(link)
    return CrossCaseList(items=list(grouped.values()), truncated=found.truncated)


@router.get(
    "/entities/{entity_id}/cross-case-matches", response_model=CrossCaseLinks, response_model_by_alias=True
)
async def list_entity_cross_case_matches(entity_id: str, s: DbSession) -> CrossCaseLinks:
    """Entities of other cases that are the same thing as this one (or the entity it was merged
    into), with their cases (GRAPH-006)."""
    try:
        entity = await queries.get_entity(s, entity_id)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc
    found = await crosscase.cross_case_matches(s, entity.case_id, entity_id=entity.id)
    return CrossCaseLinks(items=[link for _, link in await _links(s, found.items)], truncated=found.truncated)
