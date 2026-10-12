"""Entities with their statements, operator statements, the graph view and pivots (07 §2, GRAPH-002,
GRAPH-005, GRAPH-007)."""

from __future__ import annotations

from datetime import datetime
from typing import Annotated, Any

from fastapi import APIRouter, Query
from pydantic import BaseModel, ConfigDict, Field, StringConstraints
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.cases.models import Case
from heimdall.graph import queries
from heimdall.graph.models import Entity
from heimdall.graph.service import GraphError, Source, retract_statement, root_of, write_entity
from heimdall.jobs.pivots import pivots_for

router = APIRouter(tags=["graph"], dependencies=[RequireOperator])

OPERATOR = Source(origin="operator", actor="operator", confidence=1.0)  # 03 §6

Properties = dict[str, list[Annotated[str, Field(max_length=100000)]]]


class EntityOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    case_id: str
    schema_: str = Field(alias="schema", serialization_alias="schema")
    caption: str
    fingerprint: str | None
    merged_into: str | None = Field(description="The entity this one was merged into (GRAPH-004)")
    created_at: datetime
    updated_at: datetime


class EntityPage(BaseModel):
    items: list[EntityOut]
    next_cursor: str | None = None


class StatementOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: int
    entity_id: str = Field(description="The entity holding it: this one, or one merged into it")
    prop: str
    prop_type: str
    value: str
    origin: str
    adapter: str | None
    run_id: str | None
    evidence_sha256: str | None
    confidence: float
    observed_at: datetime
    first_seen: datetime
    last_seen: datetime
    ai_status: str | None = Field(description="proposed/accepted/rejected for AI output (AI-001)")
    ai_meta: dict[str, Any] | None = Field(
        default=None,
        description="AI output (AI-002): provider, model, prompt version and the cited passage "
        "(quote, start, end in the evidence item's text)",
    )
    retracted_at: datetime | None


class EntityDetail(EntityOut):
    """A merged-away entity shows only its own statements and names its root in `merged_into`;
    the root shows the statements of everything merged into it."""

    properties: dict[str, list[str]] = Field(
        description="Values of the live statements by property (AI proposals left out)"
    )
    statements: list[StatementOut]


class EntityIn(BaseModel):
    schema_: str = Field(alias="schema", max_length=80)
    properties: Properties


class EntityPatch(BaseModel):
    add: Properties = Field(default_factory=dict, description="Statements to add, by property")
    retract: list[int] = Field(default_factory=list, max_length=500, description="Statement ids")


class GraphNode(EntityOut):
    depth: int


class GraphEdge(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    source_id: str
    target_id: str
    rel_entity_id: str | None = Field(description="The interval entity, for edge schemata (Ownership, ...)")
    schema_: str = Field(alias="schema", serialization_alias="schema")
    prop: str | None = Field(description="The entity-typed property, for edges that aren't an edge schema")
    directed: bool


class GraphOut(BaseModel):
    nodes: list[GraphNode]
    edges: list[GraphEdge]
    truncated: bool


class GraphFacets(BaseModel):
    """What the graph view's filters can pick from (GRAPH-005)."""

    schemata: dict[str, int] = Field(description="Entities by schema (interval schemata aside)")
    sources: dict[str, int] = Field(
        description="Entities by source: the adapter of their statements, or `operator`/`ai`"
    )
    seen_from: datetime | None = Field(description="Earliest last_seen of a live statement")
    seen_to: datetime | None


class PivotOut(BaseModel):
    adapter: str
    title: str
    kind: str = Field(description="Url, Image, Video, Audio, Evidence or a schema name")
    value: str
    input: dict[str, Any] = Field(description="The job input that runs this pivot (POST .../jobs)")
    enabled: bool
    off_reason: str | None
    noisy: bool = Field(description="Needs the case's noisy-actions switch (06 §4)")


def _problem(exc: GraphError) -> Problem:
    return Problem(exc.status, exc.detail)


async def _case(s: AsyncSession, case_id: str) -> Case:
    case = await s.get(Case, case_id)
    if case is None:
        raise Problem(404, "case not found")
    return case


def _entity_out(entity: Entity) -> dict[str, Any]:
    return {
        "id": entity.id,
        "case_id": entity.case_id,
        "schema": entity.schema,
        "caption": entity.caption,
        "fingerprint": entity.fingerprint,
        "merged_into": entity.merged_into,
        "created_at": entity.created_at,
        "updated_at": entity.updated_at,
    }


async def entity_detail(s: AsyncSession, entity: Entity) -> EntityDetail:
    statements = await queries.statements_of(s, entity.id)
    properties: dict[str, list[str]] = {}
    for st in statements:
        if st.ai_status in (None, "accepted") and st.value not in properties.setdefault(st.prop, []):
            properties[st.prop].append(st.value)
    return EntityDetail.model_validate(
        {
            **_entity_out(entity),
            "properties": {k: v for k, v in properties.items() if v},
            "statements": [StatementOut.model_validate(st) for st in statements],
        }
    )


@router.get("/cases/{case_id}/entities", response_model=EntityPage, response_model_by_alias=True)
async def list_entities(
    case_id: str,
    s: DbSession,
    schema: Annotated[list[str] | None, Query()] = None,
    q: Annotated[str | None, Query(max_length=200)] = None,
    limit: Annotated[int, Query(ge=1, le=1000)] = 200,
) -> EntityPage:
    await _case(s, case_id)
    entities = await queries.list_entities(s, case_id, schemata=schema, q=q, limit=limit)
    return EntityPage(items=[EntityOut.model_validate(_entity_out(e)) for e in entities])


@router.post(
    "/cases/{case_id}/entities", response_model=EntityDetail, status_code=201, response_model_by_alias=True
)
async def create_entity(case_id: str, body: EntityIn, s: DbSession) -> EntityDetail:
    """Operator-entered statements (confidence 1.0). An entity with a strong identifier that already
    exists in the case gets the statements added rather than a duplicate, and entity resolution
    runs (GRAPH-003): the answer is the entity carrying the statements, which may be an older one."""
    await _case(s, case_id)
    try:
        written = await write_entity(
            s, case_id=case_id, schema=body.schema_, props=body.properties, source=OPERATOR
        )
    except GraphError as exc:
        raise _problem(exc) from exc
    return await entity_detail(s, written.entity)


@router.get("/entities/{entity_id}", response_model=EntityDetail, response_model_by_alias=True)
async def get_entity(entity_id: str, s: DbSession) -> EntityDetail:
    try:
        return await entity_detail(s, await queries.get_entity(s, entity_id))
    except GraphError as exc:
        raise _problem(exc) from exc


@router.patch("/entities/{entity_id}", response_model=EntityDetail, response_model_by_alias=True)
async def update_entity(entity_id: str, body: EntityPatch, s: DbSession) -> EntityDetail:
    """Add operator statements and retract statements (any origin, including statements of entities
    merged into this one). Retracted statements stay on record with their provenance. On a merged
    entity, added statements go to the entity it was merged into."""
    try:
        entity = await queries.get_entity(s, entity_id)
        if any(body.add.values()):
            await write_entity(
                s,
                case_id=entity.case_id,
                schema=entity.schema,
                props=body.add,
                source=OPERATOR,
                entity_id=entity.id,
            )
        for statement_id in body.retract:
            await retract_statement(s, statement_id, entity_id=entity.id)
        return await entity_detail(s, await queries.get_entity(s, await root_of(s, entity_id)))
    except GraphError as exc:
        raise _problem(exc) from exc


@router.get("/cases/{case_id}/graph", response_model=GraphOut, response_model_by_alias=True)
async def get_graph(
    case_id: str,
    s: DbSession,
    root: Annotated[str | None, Query(max_length=80, description="Omit for the whole case")] = None,
    depth: Annotated[int, Query(ge=0, le=queries.MAX_DEPTH)] = 1,
    schema: Annotated[list[str] | None, Query(description="Schemata the walk may reach")] = None,
    source: Annotated[
        list[Annotated[str, StringConstraints(max_length=80)]] | None,
        Query(
            max_length=50, description="Adapter names or `operator`/`ai`: entities with a statement from one"
        ),
    ] = None,
    since: Annotated[
        datetime | None, Query(description="Entities with a statement seen at or after this")
    ] = None,
    limit: Annotated[int, Query(ge=1, le=queries.MAX_NODES)] = 500,
) -> GraphOut:
    """The neighbourhood of `root`: entities within `depth` hops, nearest first, and the edges
    between them. Without `root`, the case's entities, newest change first, at depth 0. `source`
    and `since` keep the entities, and the edges, that have a statement from those sources seen
    since then; the root always stays. AI proposals and retracted statements make no edges (AI-001)."""
    await _case(s, case_id)
    flt = queries.GraphFilter(sources=tuple(source or ()), since=since)
    try:
        if root is None:
            hood = await queries.case_graph(s, case_id, schemata=schema, limit=limit, flt=flt)
        else:
            hood = await queries.neighbourhood(
                s, case_id, root, depth=depth, schemata=schema, limit=limit, flt=flt
            )
    except GraphError as exc:
        raise _problem(exc) from exc
    return GraphOut(
        nodes=[GraphNode.model_validate({**_entity_out(n.entity), "depth": n.depth}) for n in hood.nodes],
        edges=[GraphEdge.model_validate(e) for e in hood.edges],
        truncated=hood.truncated,
    )


@router.get("/cases/{case_id}/graph/facets", response_model=GraphFacets)
async def get_graph_facets(case_id: str, s: DbSession) -> GraphFacets:
    await _case(s, case_id)
    f = await queries.facets(s, case_id)
    return GraphFacets(schemata=f.schemata, sources=f.sources, seen_from=f.seen_from, seen_to=f.seen_to)


@router.get("/entities/{entity_id}/pivots", response_model=list[PivotOut])
async def list_pivots(entity_id: str, s: DbSession, state: State) -> list[PivotOut]:
    """Adapters that take this entity, or one of its values, as input, each with the input that
    runs it (GRAPH-007). Adapters that are off are listed with the reason."""
    try:
        entity = await queries.get_entity(s, entity_id)
    except GraphError as exc:
        raise _problem(exc) from exc
    return [
        PivotOut.model_validate(p, from_attributes=True) for p in await pivots_for(s, state.registry, entity)
    ]
