"""Statement writes (03 §5, GRAPH-002): the one write path for entities, used by `ctx.emit_entity`
and by the operator's API. Every write is audited in the same transaction (05 §3).

Every graph change in a case (writes, merges, undo, split) first takes the case's graph lock, so
they run one at a time per case: entity resolution then always sees the entities an earlier write
created, and two merges can't deadlock over each other's rows.

Merged entities (GRAPH-003/004) keep their own statements and point at the entity they were merged
into. The root of that chain carries the caption and edges of the whole cluster, and references to
any member resolve to the root. Writes aimed at a member stay on the member and show on the root.
"""

from __future__ import annotations

import hashlib
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass
from typing import Any

from followthemoney.exc import InvalidData
from sqlalchemy import Boolean, bindparam, delete, func, insert, literal_column, select, text, update
from sqlalchemy.dialects.postgresql import ARRAY
from sqlalchemy.dialects.postgresql import insert as pg_insert
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.types import String

from heimdall.audit.service import append as audit
from heimdall.core.canonical import canonical_json
from heimdall.core.timeutil import utcnow
from heimdall.graph import identity
from heimdall.graph.edges import edges_for
from heimdall.graph.model import model
from heimdall.graph.models import ORIGINS, Edge, Entity, Statement
from heimdall.graph.normalize import NormalizationError
from heimdall.graph.props import CleanValue, InvalidProps, caption, clean_props


class GraphError(Exception):
    def __init__(self, detail: str, *, status: int) -> None:
        super().__init__(detail)
        self.detail = detail
        self.status = status


@dataclass(frozen=True)
class Source:
    """Provenance shared by every statement of one write (GRAPH-002)."""

    origin: str  # adapter | operator | ai
    actor: str  # audit actor: operator, adapter:<name>
    adapter: str | None = None
    run_id: str | None = None
    evidence_sha256: str | None = None
    confidence: float = 1.0
    ai_status: str | None = None  # 'proposed' for AI output until the operator accepts it (AI-001)
    ai_meta: Mapping[str, str] | None = None  # AI output: provider, model, prompt version (AI-002)


# Per property, per value as given: where in the evidence text an AI statement comes from (AI-002),
# {"quote", "start", "end"}.
Citations = Mapping[str, Mapping[str, Mapping[str, Any]]]


@dataclass(frozen=True)
class WriteResult:
    entity: Entity  # the entity now showing the statements: the root, if resolution merged it
    created: bool
    new_statements: int


_DEFAULT_CONFIDENCE = {"browser": 0.8, "ai": 0.7}  # 03 §6; any other adapter kind states 1.0


def default_confidence(adapter_kind: str) -> float:
    """The confidence of an adapter's statements when it passes none (03 §6)."""
    return _DEFAULT_CONFIDENCE.get(adapter_kind, 1.0)


# In an upsert's RETURNING: true when the row was inserted, false when an existing row was updated.
_INSERTED = literal_column("xmax = 0", Boolean)


def key_of(
    entity_id: str,
    prop: str,
    value: str,
    origin: str,
    adapter: str | None,
    evidence_sha256: str | None,
    run_id: str | None = None,
) -> str:
    parts = [entity_id, prop, value, origin, adapter or "", evidence_sha256 or ""]
    if origin == "ai":
        # Each extraction run's proposals are its own rows (ADR-0024): a rerun, perhaps with a new
        # prompt or model, never inherits an earlier run's status, group or provenance.
        parts.append(run_id or "")
    return hashlib.sha1(canonical_json(parts).encode(), usedforsecurity=False).hexdigest()


def statement_key(entity_id: str, value: CleanValue, source: Source) -> str:
    return key_of(
        entity_id,
        value.prop,
        value.value,
        source.origin,
        source.adapter,
        source.evidence_sha256,
        source.run_id,
    )


_GRAPH_LOCK = 0x47524150  # "GRAP"; the second key is the case


async def lock_case(session: AsyncSession, case_id: str) -> None:
    """Serialise graph changes within one case until the transaction ends (re-entrant)."""
    await session.execute(
        text("SELECT pg_advisory_xact_lock(:ns, hashtext(:case))"), {"ns": _GRAPH_LOCK, "case": case_id}
    )


_ROOTS = text(
    """
    WITH RECURSIVE up(start, id, merged_into) AS (
        SELECT e.id, e.id, e.merged_into FROM graph.entity e WHERE e.id = ANY(:ids)
      UNION ALL
        SELECT up.start, e.id, e.merged_into FROM up JOIN graph.entity e ON e.id = up.merged_into
    )
    SELECT start, id FROM up WHERE merged_into IS NULL
    """
).bindparams(bindparam("ids", type_=ARRAY(String)))

_CLUSTER = text(
    """
    WITH RECURSIVE down(id) AS (
        SELECT CAST(:root AS varchar)
      UNION
        SELECT e.id FROM graph.entity e JOIN down ON e.merged_into = down.id
    )
    SELECT id FROM down
    """
).bindparams(bindparam("root", type_=String))


_CLUSTERS = text(
    """
    WITH RECURSIVE down(root, id) AS (
        SELECT e.id, e.id FROM graph.entity e WHERE e.id = ANY(:roots)
      UNION
        SELECT down.root, e.id FROM graph.entity e JOIN down ON e.merged_into = down.id
    )
    SELECT root, id FROM down
    """
).bindparams(bindparam("roots", type_=ARRAY(String)))


async def roots_of(session: AsyncSession, ids: Iterable[str]) -> dict[str, str]:
    """Each id mapped to the entity it was (transitively) merged into, or to itself. Unknown ids
    map to themselves."""
    wanted = sorted(set(ids))
    if not wanted:
        return {}
    found = {start: root for start, root in (await session.execute(_ROOTS, {"ids": wanted})).all()}
    return {i: found.get(i, i) for i in wanted}


async def root_of(session: AsyncSession, entity_id: str) -> str:
    return (await roots_of(session, [entity_id]))[entity_id]


async def cluster_of(session: AsyncSession, entity_id: str) -> list[str]:
    """The entity and everything merged into it, transitively (not what it was merged into)."""
    return list((await session.scalars(_CLUSTER, {"root": entity_id})).all())


async def clusters_of(session: AsyncSession, roots: Iterable[str]) -> dict[str, list[str]]:
    """`cluster_of` for several entities in one query: each mapped to itself and everything merged
    into it. Unknown ids map to themselves."""
    wanted = sorted(set(roots))
    out: dict[str, list[str]] = {root: [] for root in wanted}
    if wanted:
        for root, member in (await session.execute(_CLUSTERS, {"roots": wanted})).all():
            out[root].append(member)
    return {root: members or [root] for root, members in out.items()}


def compatible(a: str, b: str) -> str | None:
    """The schema two merged entities show (the more specific one), or `None` when neither is a
    kind of the other (a Person can't be merged with a Company)."""
    try:
        return model.common_schema(a, b).name
    except InvalidData:
        return None


def is_live() -> Any:
    """Statements that count for captions and edges: not retracted, and not AI output still waiting
    for the operator or turned down (AI-001)."""
    return (Statement.retracted_at.is_(None)) & (
        Statement.ai_status.is_(None) | (Statement.ai_status == "accepted")
    )


async def own_props(session: AsyncSession, entity_id: str) -> dict[str, list[str]]:
    """The entity's own live values by property (not those of entities merged into it)."""
    props: dict[str, list[str]] = {}
    rows = await session.execute(
        select(Statement.prop, Statement.value)
        .where(Statement.entity_id == entity_id, is_live())
        .order_by(Statement.id)
    )
    for prop, value in rows.all():
        props.setdefault(prop, []).append(value)
    return props


async def recompute_fingerprint(session: AsyncSession, entity: Entity) -> None:
    """Set the 03 §3 fingerprint from the entity's own live values, so a strong identifier that was
    retracted or split off, or is only an AI proposal, matches nothing (GRAPH-003, GRAPH-006). A
    re-emit of that identifier still hashes to the entity's ID and puts it back (ADR-0022)."""
    try:
        fp = identity.fingerprint(entity.base_schema, await own_props(session, entity.id))
    except (NormalizationError, KeyError):
        return
    if fp != entity.fingerprint:
        entity.fingerprint = fp
        await session.flush()


async def _check_refs(session: AsyncSession, case_id: str, values: list[CleanValue]) -> None:
    refs = {v.value for v in values if v.prop_type == "entity"}
    if not refs:
        return
    found = set(
        (await session.scalars(select(Entity.id).where(Entity.id.in_(refs), Entity.case_id == case_id))).all()
    )
    if missing := sorted(refs - found):
        raise GraphError(f"no such entity in this case: {', '.join(missing)}", status=422)


async def _check_evidence(session: AsyncSession, case_id: str, sha256: str | None) -> None:
    if sha256 is None:
        return
    found = await session.scalar(
        text("SELECT 1 FROM evidence.item WHERE sha256 = :sha AND case_id = :case AND deleted_at IS NULL"),
        {"sha": sha256, "case": case_id},
    )
    if found is None:
        raise GraphError(f"no such evidence in this case: {sha256}", status=422)


async def _not_yet_live(
    session: AsyncSession,
    entity_id: str,
    values: list[CleanValue],
    on_invalid: Callable[[str], None] | None,
) -> list[CleanValue]:
    """AI proposals leave out values the entity (with what it was merged into) already holds live,
    from any source: there is nothing to decide about them. Reported through `on_invalid` when given."""
    rows = await session.execute(
        select(Statement.prop, Statement.value).where(
            Statement.entity_id.in_(await cluster_of(session, await root_of(session, entity_id))),
            is_live(),
            Statement.prop.in_({v.prop for v in values}),
        )
    )
    live = {(prop, value) for prop, value in rows.all()}
    kept: list[CleanValue] = []
    for v in values:
        if (v.prop, v.value) in live:
            if on_invalid is not None:
                on_invalid(f"{v.prop}: {v.value[:80]!r} is already in the graph")
            continue
        kept.append(v)
    return kept


async def write_entity(
    session: AsyncSession,
    *,
    case_id: str,
    schema: str,
    props: Mapping[str, Any],
    source: Source,
    entity_id: str | None = None,
    citations: Citations | None = None,
    on_invalid: Callable[[str], None] | None = None,
    resolve: bool = True,
) -> WriteResult:
    """Normalise `props`, find or create the entity (03 §3 ID) and add one statement per value with
    `source` as provenance. A value already stated by the same origin, adapter and evidence only
    moves its `last_seen` (and keeps the higher confidence). Pass `entity_id` to add statements to an
    existing entity, e.g. one without a strong identifier. Statements for an entity that was merged
    away stay on it, so undo gives them back to it; the entity it was merged into shows them.

    Then entity resolution runs (GRAPH-003, `resolution.resolve_entity`): a strong-identifier match
    merges, weaker matches become suggestions. AI proposals don't resolve until accepted (AI-001).

    `citations` adds each AI statement's cited passage to its `ai_meta`. With `on_invalid`, values
    that can't be stored are reported to it and skipped instead of failing the write."""
    if source.origin not in ORIGINS:
        raise ValueError(f"origin must be one of {ORIGINS}")
    if not 0.0 <= source.confidence <= 1.0:
        raise GraphError("confidence must be between 0 and 1", status=422)
    await lock_case(session, case_id)
    fingerprint: str | None = None
    try:
        values = clean_props(schema, props, on_invalid=on_invalid)
        if on_invalid is not None:
            # The identity comes from what survived cleaning, so a dropped value can't key it.
            props = {}
            for v in values:
                props.setdefault(v.prop, []).append(v.value)
        if entity_id is None:
            entity_id = identity.entity_id(case_id, schema, props)
            # An identifier that is only an AI proposal gets its fingerprint once accepted (AI-001).
            if source.ai_status != "proposed":
                fingerprint = identity.fingerprint(schema, props)
            existing = await session.get(Entity, entity_id)
        else:
            existing = await session.get(Entity, entity_id)
            if existing is None or existing.case_id != case_id:
                raise GraphError("entity not found", status=404)
    except (InvalidProps, NormalizationError) as exc:
        raise GraphError(str(exc), status=422) from exc
    if existing is not None and not model[existing.schema].is_a(schema):
        raise GraphError(f"entity {entity_id} is a {existing.schema}, not a {schema}", status=422)
    if not values:
        raise GraphError("no property values to state", status=422)
    if source.origin == "ai":
        values = await _not_yet_live(session, entity_id, values, on_invalid)
        if not values:
            raise GraphError("everything stated is already in the graph", status=409)
    await _check_refs(session, case_id, values)
    await _check_evidence(session, case_id, source.evidence_sha256)

    now = utcnow()
    created = bool(
        await session.scalar(
            pg_insert(Entity)
            .values(
                id=entity_id,
                case_id=case_id,
                schema=schema,
                base_schema=schema,
                caption="",
                fingerprint=fingerprint,
                created_at=now,
                updated_at=now,
            )
            .on_conflict_do_update(index_elements=[Entity.id], set_={"updated_at": now})
            .returning(_INSERTED)
        )
    )
    new = 0
    for value in values:
        stmt = pg_insert(Statement).values(
            key=statement_key(entity_id, value, source),
            entity_id=entity_id,
            case_id=case_id,
            prop=value.prop,
            prop_type=value.prop_type,
            value=value.value,
            value_norm=value.value_norm,
            origin=source.origin,
            adapter=source.adapter,
            run_id=source.run_id,
            evidence_sha256=source.evidence_sha256,
            confidence=source.confidence,
            observed_at=now,
            first_seen=now,
            last_seen=now,
            ai_status=source.ai_status,
            ai_meta=_ai_meta(source, value, citations),
        )
        stmt = stmt.on_conflict_do_update(
            index_elements=[Statement.key],
            index_where=Statement.retracted_at.is_(None),
            set_={
                "last_seen": now,
                "confidence": func.greatest(Statement.confidence, stmt.excluded.confidence),
            },
        ).returning(_INSERTED)
        new += int(bool(await session.scalar(stmt)))

    entity = await refresh_entity(session, entity_id)
    if created or new:
        await audit(
            session,
            actor=source.actor,
            action="statement.create",
            case_id=case_id,
            subject_type="entity",
            subject_id=entity_id,
            details={
                "schema": schema,
                "created": created,
                "statements": new,
                "props": sorted({v.prop for v in values}),
                "run_id": source.run_id,
                "evidence_sha256": source.evidence_sha256,
            },
        )
    if resolve and source.ai_status != "proposed":
        from heimdall.graph.resolution import resolve_entity  # resolution builds on this module

        entity = await resolve_entity(session, entity_id)
    return WriteResult(entity=entity, created=created, new_statements=new)


def _ai_meta(source: Source, value: CleanValue, citations: Citations | None) -> dict[str, Any] | None:
    if source.ai_meta is None:
        return None
    cited = (citations or {}).get(value.prop, {}).get(value.raw)
    return {**source.ai_meta, **(dict(cited) if cited else {})}


async def refresh_entity(session: AsyncSession, entity_id: str) -> Entity:
    """Recompute the caption and rebuild the edges of the entity's root from the live statements of
    its whole cluster, with references to merged entities resolved to their roots. Call after any
    change to its statements, in the same transaction. Returns the root."""
    root_id = await root_of(session, entity_id)
    entity = await session.get(Entity, root_id, populate_existing=True)
    if entity is None:
        raise GraphError("entity not found", status=404)
    members = await cluster_of(session, root_id)
    rows = (
        await session.execute(
            select(Statement.prop, Statement.prop_type, Statement.value)
            .where(Statement.entity_id.in_(members), is_live())
            .order_by(Statement.id)
        )
    ).all()
    roots = await roots_of(session, (value for _, prop_type, value in rows if prop_type == "entity"))
    values = [
        (prop, roots.get(value, value) if prop_type == "entity" else value) for prop, prop_type, value in rows
    ]
    entity.caption = caption(entity.schema, entity.id, values)
    entity.updated_at = utcnow()
    await session.execute(delete(Edge).where(Edge.entity_id.in_(members)))
    specs = edges_for(entity.schema, entity.id, values)
    if specs:
        await session.execute(
            insert(Edge),
            [
                {
                    "case_id": entity.case_id,
                    "entity_id": entity.id,
                    "source_id": e.source_id,
                    "target_id": e.target_id,
                    "rel_entity_id": e.rel_entity_id,
                    "schema": e.schema,
                    "prop": e.prop,
                    "directed": e.directed,
                }
                for e in specs
            ],
        )
    await session.flush()
    return entity


async def retract_statement(
    session: AsyncSession, statement_id: int, *, actor: str = "operator", entity_id: str | None = None
) -> Statement:
    """Mark a statement retracted. It stays on record with its provenance; captions and edges stop
    counting it. With `entity_id`, the statement must belong to that entity or one merged into it."""
    statement = await session.get(Statement, statement_id)
    if statement is None or (
        entity_id is not None and statement.entity_id not in await cluster_of(session, entity_id)
    ):
        raise GraphError("statement not found", status=404)
    await lock_case(session, statement.case_id)
    if statement.retracted_at is not None:
        return statement
    await session.execute(update(Statement).where(Statement.id == statement_id).values(retracted_at=utcnow()))
    owner = await session.get(Entity, statement.entity_id, populate_existing=True)
    assert owner is not None
    await recompute_fingerprint(session, owner)
    await refresh_entity(session, statement.entity_id)
    await audit(
        session,
        actor=actor,
        action="statement.retract",
        case_id=statement.case_id,
        subject_type="entity",
        subject_id=statement.entity_id,
        details={"statement_id": statement_id, "prop": statement.prop},
    )
    await session.refresh(statement)
    return statement
