"""Reads over the statement store: entity lists, an entity with its statements, value pivots,
neighbourhoods and the graph view's filters (03 §4, GRAPH-002, GRAPH-005). Merged-away entities
(GRAPH-003/004) are left out of lists, pivots and neighbourhoods; their statements show on the
entity they were merged into."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime

from sqlalchemy import ColumnElement, and_, bindparam, exists, func, or_, select, text, true
from sqlalchemy.dialects.postgresql import ARRAY
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import InstrumentedAttribute
from sqlalchemy.types import Boolean, DateTime, Integer, String

from heimdall.graph.model import model
from heimdall.graph.models import Edge, Entity, Statement
from heimdall.graph.props import pivot_forms
from heimdall.graph.service import GraphError, cluster_of, is_live, roots_of

MAX_DEPTH = 3
MAX_NODES = 2000


async def list_entities(
    session: AsyncSession,
    case_id: str,
    *,
    schemata: list[str] | None = None,
    q: str | None = None,
    limit: int = 200,
) -> list[Entity]:
    """A case's entities, newest change first. `q` matches the caption, case-insensitively. Entities
    known only from AI proposals (none accepted yet) aren't listed; the proposals queue shows them."""
    live = select(Statement.id).where(Statement.entity_id == Entity.id, is_live()).exists()
    stmt = select(Entity).where(Entity.case_id == case_id, Entity.merged_into.is_(None), live)
    if schemata:
        stmt = stmt.where(Entity.schema.in_(schemata))
    if q:
        escaped = q.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        stmt = stmt.where(Entity.caption.ilike(f"%{escaped}%", escape="\\"))
    stmt = stmt.order_by(Entity.updated_at.desc(), Entity.id).limit(limit)
    return list((await session.scalars(stmt)).all())


async def count_entities(session: AsyncSession, case_id: str) -> int:
    """How many entities `list_entities` would list without a limit."""
    live = select(Statement.id).where(Statement.entity_id == Entity.id, is_live()).exists()
    stmt = (
        select(func.count())
        .select_from(Entity)
        .where(Entity.case_id == case_id, Entity.merged_into.is_(None), live)
    )
    return int(await session.scalar(stmt) or 0)


async def get_entity(session: AsyncSession, entity_id: str) -> Entity:
    entity = await session.get(Entity, entity_id)
    if entity is None:
        raise GraphError("entity not found", status=404)
    return entity


async def statements_of(
    session: AsyncSession, entity_id: str, *, include_retracted: bool = False
) -> list[Statement]:
    """Every statement of the entity and of the entities merged into it, with provenance, AI
    proposals included (the caller shows their status); retracted ones only on request."""
    stmt = select(Statement).where(Statement.entity_id.in_(await cluster_of(session, entity_id)))
    if not include_retracted:
        stmt = stmt.where(Statement.retracted_at.is_(None))
    return list((await session.scalars(stmt.order_by(Statement.prop, Statement.id))).all())


@dataclass(frozen=True)
class PivotHit:
    entity: Entity
    prop: str
    value: str


async def find_by_value(
    session: AsyncSession, value: str, *, case_id: str | None = None, limit: int = 200
) -> list[PivotHit]:
    """Entities holding `value` in any pivotable property ("all entities with this email"), in one
    case or across cases. The value is matched in each normal form it can take (03 §3). A value held
    by a merged entity is reported on the entity it was merged into."""
    forms = pivot_forms(value)
    if not forms:
        return []
    stmt = (
        select(Statement.entity_id, Statement.prop, Statement.value)
        .where(
            Statement.value_norm.in_(forms),
            is_live(),
        )
        .distinct()
        .limit(limit)
    )
    if case_id is not None:
        stmt = stmt.where(Statement.case_id == case_id)
    rows = (await session.execute(stmt)).all()
    roots = await roots_of(session, (row.entity_id for row in rows))
    entities = {
        e.id: e
        for e in (await session.scalars(select(Entity).where(Entity.id.in_(set(roots.values()))))).all()
    }
    hits: dict[tuple[str, str, str], PivotHit] = {}
    for entity_id, prop, val in rows:
        root = entities[roots[entity_id]]
        hits.setdefault((root.id, prop, val), PivotHit(root, prop, val))
    return list(hits.values())


@dataclass(frozen=True)
class GraphFilter:
    """The graph view's source and time filters (GRAPH-005). An entity passes when at least one of
    its live statements (AI proposals left out) came from one of `sources` (an adapter name, or the
    origin `operator`/`ai`) and was last seen at or after `since`."""

    sources: tuple[str, ...] = ()
    since: datetime | None = None

    @property
    def active(self) -> bool:
        return bool(self.sources) or self.since is not None


def _live() -> ColumnElement[bool]:
    return and_(
        Statement.retracted_at.is_(None),
        or_(Statement.ai_status.is_(None), Statement.ai_status == "accepted"),
    )


def _passes(
    entity_id: ColumnElement[str] | InstrumentedAttribute[str], flt: GraphFilter
) -> ColumnElement[bool]:
    if not flt.active:
        return true()
    cond = [Statement.entity_id == entity_id, _live()]
    if flt.sources:
        cond.append(or_(Statement.adapter.in_(flt.sources), Statement.origin.in_(flt.sources)))
    if flt.since is not None:
        cond.append(Statement.last_seen >= flt.since)
    return exists().where(*cond)


def edge_schemata() -> list[str]:
    """Interval schemata (Ownership, HdResolvesTo, ...): drawn as edges, never as nodes."""
    return sorted(name for name, schema in model.schemata.items() if schema.edge)


@dataclass(frozen=True)
class Node:
    entity: Entity
    depth: int


@dataclass(frozen=True)
class Neighbourhood:
    nodes: list[Node]
    edges: list[Edge]
    truncated: bool


# `:filtered` short-cuts the source/time test when no filter is set; with one, both the entities the
# walk reaches and the entities whose statements made the edges it walks along must pass it.
_WALK = text(
    """
    WITH RECURSIVE walk(id, depth) AS (
        SELECT CAST(:root AS varchar), 0
      UNION
        SELECT n.id, w.depth + 1
        FROM walk w
        JOIN graph.edge e ON e.case_id = :case_id AND (e.source_id = w.id OR e.target_id = w.id)
         AND (NOT :filtered OR EXISTS (
            SELECT 1 FROM graph.statement st
            WHERE st.entity_id = e.entity_id
              AND st.retracted_at IS NULL
              AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
              AND (cardinality(:sources) = 0 OR st.adapter = ANY(:sources) OR st.origin = ANY(:sources))
              AND (CAST(:since AS timestamptz) IS NULL OR st.last_seen >= :since)
         ))
        JOIN graph.entity n
          ON n.id = CASE WHEN e.source_id = w.id THEN e.target_id ELSE e.source_id END
         AND n.case_id = :case_id
         AND n.merged_into IS NULL
         AND (cardinality(:schemata) = 0 OR n.schema = ANY(:schemata))
         AND (NOT :filtered OR EXISTS (
            SELECT 1 FROM graph.statement st
            WHERE st.entity_id = n.id
              AND st.retracted_at IS NULL
              AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
              AND (cardinality(:sources) = 0 OR st.adapter = ANY(:sources) OR st.origin = ANY(:sources))
              AND (CAST(:since AS timestamptz) IS NULL OR st.last_seen >= :since)
         ))
        WHERE w.depth < :depth
    )
    SELECT id, min(depth) AS depth FROM walk GROUP BY id ORDER BY min(depth), id LIMIT :limit
    """
).bindparams(
    bindparam("root", type_=String),
    bindparam("case_id", type_=String),
    bindparam("schemata", type_=ARRAY(String)),
    bindparam("depth", type_=Integer),
    bindparam("limit", type_=Integer),
    bindparam("filtered", type_=Boolean),
    bindparam("sources", type_=ARRAY(String)),
    bindparam("since", type_=DateTime(timezone=True)),
)


async def _edges_between(session: AsyncSession, case_id: str, ids: list[str], flt: GraphFilter) -> list[Edge]:
    stmt = (
        select(Edge)
        .where(
            Edge.case_id == case_id,
            Edge.source_id.in_(ids),
            Edge.target_id.in_(ids),
            _passes(Edge.entity_id, flt),
        )
        .order_by(Edge.id)
    )
    return list((await session.scalars(stmt)).all())


async def neighbourhood(
    session: AsyncSession,
    case_id: str,
    root_id: str,
    *,
    depth: int = 1,
    schemata: list[str] | None = None,
    limit: int = 500,
    flt: GraphFilter | None = None,
) -> Neighbourhood:
    """Entities within `depth` hops of `root_id` (edges walked in both directions), and the edges
    between them. `schemata` and `flt` limit which entities the walk may reach and which edges it
    may walk; the root always counts. At most `limit` nodes, nearest first; `truncated` says some
    were left out."""
    flt = flt or GraphFilter()
    root = await session.get(Entity, root_id)
    if root is None or root.case_id != case_id or root.merged_into is not None:
        raise GraphError("entity not found", status=404)
    depth = max(0, min(depth, MAX_DEPTH))
    limit = max(1, min(limit, MAX_NODES))
    rows = (
        await session.execute(
            _WALK,
            {
                "root": root_id,
                "case_id": case_id,
                "schemata": list(schemata or []),
                "depth": depth,
                "limit": limit + 1,
                "filtered": flt.active,
                "sources": list(flt.sources),
                "since": flt.since,
            },
        )
    ).all()
    truncated = len(rows) > limit
    depths = {row.id: row.depth for row in rows[:limit]}
    entities = (await session.scalars(select(Entity).where(Entity.id.in_(depths)))).all()
    nodes = sorted((Node(e, depths[e.id]) for e in entities), key=lambda n: (n.depth, n.entity.id))
    edges = await _edges_between(session, case_id, list(depths), flt)
    return Neighbourhood(nodes=nodes, edges=edges, truncated=truncated)


async def case_graph(
    session: AsyncSession,
    case_id: str,
    *,
    schemata: list[str] | None = None,
    limit: int = 500,
    flt: GraphFilter | None = None,
) -> Neighbourhood:
    """The case's graph without a root, for the graph view's first look: its entities (interval
    entities aside, they are the edges), newest change first, at depth 0, and the edges between
    them."""
    flt = flt or GraphFilter()
    limit = max(1, min(limit, MAX_NODES))
    stmt = select(Entity).where(
        Entity.case_id == case_id,
        Entity.merged_into.is_(None),
        Entity.schema.not_in(edge_schemata()),
        _passes(Entity.id, flt),
    )
    if schemata:
        stmt = stmt.where(Entity.schema.in_(schemata))
    rows = list(
        (await session.scalars(stmt.order_by(Entity.updated_at.desc(), Entity.id).limit(limit + 1))).all()
    )
    entities = rows[:limit]
    edges = await _edges_between(session, case_id, [e.id for e in entities], flt)
    return Neighbourhood(nodes=[Node(e, 0) for e in entities], edges=edges, truncated=len(rows) > limit)


@dataclass(frozen=True)
class Facets:
    """What the graph view's filters can choose from: entity counts by schema and by source, and
    when the case's statements were seen first and last."""

    schemata: dict[str, int]
    sources: dict[str, int]
    seen_from: datetime | None
    seen_to: datetime | None


async def facets(session: AsyncSession, case_id: str) -> Facets:
    schemata = (
        await session.execute(
            select(Entity.schema, func.count())
            .where(
                Entity.case_id == case_id,
                Entity.merged_into.is_(None),
                Entity.schema.not_in(edge_schemata()),
            )
            .group_by(Entity.schema)
        )
    ).all()
    source = func.coalesce(Statement.adapter, Statement.origin)
    live = and_(
        Statement.case_id == case_id,
        _live(),
        Statement.entity_id.in_(
            select(Entity.id).where(
                Entity.case_id == case_id,
                Entity.merged_into.is_(None),
                Entity.schema.not_in(edge_schemata()),
            )
        ),
    )
    sources = (
        await session.execute(
            select(source, func.count(Statement.entity_id.distinct())).where(live).group_by(source)
        )
    ).all()
    seen_from, seen_to = (
        await session.execute(
            select(func.min(Statement.last_seen), func.max(Statement.last_seen)).where(live)
        )
    ).one()
    return Facets(
        schemata={name: n for name, n in sorted(schemata)},
        sources={name: n for name, n in sorted(sources)},
        seen_from=seen_from,
        seen_to=seen_to,
    )
