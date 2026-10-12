"""Reads over the statement store: entity lists, an entity with its statements, value pivots and
neighbourhoods (03 §4, GRAPH-002). Merged-away entities (GRAPH-003/004) are left out of lists,
pivots and neighbourhoods; their statements show on the entity they were merged into."""

from __future__ import annotations

from dataclasses import dataclass

from sqlalchemy import bindparam, select, text
from sqlalchemy.dialects.postgresql import ARRAY
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.types import Integer, String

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
class Node:
    entity: Entity
    depth: int


@dataclass(frozen=True)
class Neighbourhood:
    nodes: list[Node]
    edges: list[Edge]
    truncated: bool


_WALK = text(
    """
    WITH RECURSIVE walk(id, depth) AS (
        SELECT CAST(:root AS varchar), 0
      UNION
        SELECT n.id, w.depth + 1
        FROM walk w
        JOIN graph.edge e ON e.case_id = :case_id AND (e.source_id = w.id OR e.target_id = w.id)
        JOIN graph.entity n
          ON n.id = CASE WHEN e.source_id = w.id THEN e.target_id ELSE e.source_id END
         AND n.case_id = :case_id
         AND n.merged_into IS NULL
         AND (cardinality(:schemata) = 0 OR n.schema = ANY(:schemata))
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
)


async def neighbourhood(
    session: AsyncSession,
    case_id: str,
    root_id: str,
    *,
    depth: int = 1,
    schemata: list[str] | None = None,
    limit: int = 500,
) -> Neighbourhood:
    """Entities within `depth` hops of `root_id` (edges walked in both directions), and the edges
    between them. `schemata` limits which entities the walk may reach; the root always counts.
    At most `limit` nodes, nearest first; `truncated` says some were left out."""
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
            },
        )
    ).all()
    truncated = len(rows) > limit
    depths = {row.id: row.depth for row in rows[:limit]}
    entities = (await session.scalars(select(Entity).where(Entity.id.in_(depths)))).all()
    nodes = sorted((Node(e, depths[e.id]) for e in entities), key=lambda n: (n.depth, n.entity.id))
    ids = list(depths)
    edges = (
        await session.scalars(
            select(Edge)
            .where(Edge.case_id == case_id, Edge.source_id.in_(ids), Edge.target_id.in_(ids))
            .order_by(Edge.id)
        )
    ).all()
    return Neighbourhood(nodes=nodes, edges=list(edges), truncated=truncated)
