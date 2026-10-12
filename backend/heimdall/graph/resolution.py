"""Entity resolution (03 §5 step 3, GRAPH-003/004): strong-identifier auto-merge, merge suggestions,
and the operator's merge, undo and split.

A merge never moves or rewrites a statement. The merged entity keeps its statements and gets
`merged_into`; the kept entity (the root) shows the statements of its whole cluster, and edges that
named the merged entity are rebuilt to name the root. Undo clears `merged_into` and rebuilds both
sides, so it restores exactly what was there before. Split is the one operation that moves
statements: it copies the chosen ones, with their provenance, onto a new entity and retracts the
originals, which stay on record.

Pairs the operator keeps apart (a rejected suggestion, an undone merge, a split) are stored as
rejected suggestions, and neither auto-merge nor suggestions bring them together again.

Strong matches merge on their own: the same strong identifier (03 §3 fingerprint: domain, IMO,
ICAO hex, LEI, platform + username, ...) or, for people and organisations, the same email. Weaker
matches only become suggestions (`_RULES`). Two entities whose strong identifiers differ are never
matched, and schemata merge only when one is a kind of the other.
"""

from __future__ import annotations

from collections import defaultdict
from collections.abc import Iterable
from dataclasses import dataclass

from sqlalchemy import and_, or_, select, update
from sqlalchemy.dialects.postgresql import insert as pg_insert
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.service import append as audit
from heimdall.core.ids import new_id
from heimdall.core.timeutil import utcnow
from heimdall.graph import identity
from heimdall.graph.model import model
from heimdall.graph.models import Entity, MergeLog, MergeSuggestion, Statement
from heimdall.graph.normalize import NormalizationError
from heimdall.graph.service import (
    GraphError,
    cluster_of,
    compatible,
    is_live,
    key_of,
    lock_case,
    refresh_entity,
    root_of,
    roots_of,
)

SYSTEM = "system"
MAX_ROUNDS = 50  # strong merges per write; a write rarely makes more than one

# Weak matches (GRAPH-003): the properties both entities must share a value of, best first.
# A name alone is too common to suggest anything.
_GROUPS: dict[str, tuple[str, ...]] = {
    "name": ("name",),
    "birthDate": ("birthDate",),
    "country": ("country", "jurisdiction"),
    "address": ("address",),
    "phone": ("phone",),
    "email": ("email",),
}
_RULES: tuple[tuple[frozenset[str], float, str], ...] = (
    (frozenset({"name", "birthDate"}), 0.9, "same name and birth date"),
    (frozenset({"phone"}), 0.8, "same phone number"),
    (frozenset({"email"}), 0.8, "same email"),
    (frozenset({"name", "address"}), 0.7, "same name and address"),
    (frozenset({"name", "country"}), 0.6, "same name and country"),
)
_GROUP_OF = {prop: group for group, props in _GROUPS.items() for prop in props}


def _pair(a: str, b: str) -> tuple[str, str]:
    return (a, b) if a < b else (b, a)


async def _entity(session: AsyncSession, entity_id: str, *, lock: bool = False) -> Entity:
    stmt = select(Entity).where(Entity.id == entity_id).execution_options(populate_existing=True)
    entity = await session.scalar(stmt.with_for_update() if lock else stmt)
    if entity is None:
        raise GraphError(f"no such entity: {entity_id}", status=404)
    return entity


async def _kept_apart(session: AsyncSession, a: list[str], b: list[str]) -> bool:
    """True when the operator rejected, split or un-merged any pair across the two clusters."""
    found = await session.scalar(
        select(MergeSuggestion.id)
        .where(
            MergeSuggestion.status == "rejected",
            or_(
                and_(MergeSuggestion.entity_a.in_(a), MergeSuggestion.entity_b.in_(b)),
                and_(MergeSuggestion.entity_a.in_(b), MergeSuggestion.entity_b.in_(a)),
            ),
        )
        .limit(1)
    )
    return found is not None


async def _fingerprints(session: AsyncSession, members: list[str]) -> set[str]:
    rows = await session.scalars(
        select(Entity.fingerprint).where(Entity.id.in_(members), Entity.fingerprint.is_not(None))
    )
    return {fp for fp in rows.all() if fp}


async def _keep_apart(session: AsyncSession, case_id: str, a: str, b: str, reason: str) -> None:
    first, second = _pair(a, b)
    stmt = pg_insert(MergeSuggestion).values(
        id=new_id(),
        case_id=case_id,
        entity_a=first,
        entity_b=second,
        reason=reason,
        score=0.0,
        status="rejected",
    )
    await session.execute(
        stmt.on_conflict_do_update(
            index_elements=[MergeSuggestion.entity_a, MergeSuggestion.entity_b],
            set_={"status": "rejected", "updated_at": utcnow()},
        )
    )


async def _refresh_referrers(session: AsyncSession, case_id: str, ids: Iterable[str]) -> None:
    """Rebuild the edges of every entity whose statements name one of `ids`, so they point at the
    right root after a merge, undo or split."""
    ids = list(ids)
    if not ids:
        return
    holders = (
        await session.scalars(
            select(Statement.entity_id)
            .where(
                Statement.case_id == case_id,
                Statement.prop_type == "entity",
                Statement.value.in_(ids),
                Statement.retracted_at.is_(None),
            )
            .distinct()
        )
    ).all()
    for root in sorted(set((await roots_of(session, holders)).values())):
        await refresh_entity(session, root)


async def _recompute_schema(session: AsyncSession, entity_id: str) -> None:
    """Set the schema of the entity and of everything it is merged into, from their own schemata
    and the schemata of what is (still) merged into them."""
    current: str | None = entity_id
    while current is not None:
        entity = await _entity(session, current)
        children = (await session.scalars(select(Entity.schema).where(Entity.merged_into == current))).all()
        schema = entity.base_schema
        for child in children:
            schema = compatible(schema, child) or schema
        entity.schema = schema
        current = entity.merged_into
    await session.flush()


@dataclass(frozen=True)
class Merged:
    log: MergeLog
    kept: Entity


async def merge(
    session: AsyncSession,
    kept_id: str,
    merged_id: str,
    *,
    actor: str = "operator",
    reason: str = "merged by the operator",
    suggestion_id: str | None = None,
) -> Merged:
    """Merge `merged_id` (its whole cluster) into `kept_id`'s root (GRAPH-004). The kept entity shows
    the more specific of the two schemata. Logged and audited; undo with `undo_merge`."""
    first, second = await _entity(session, kept_id), await _entity(session, merged_id)
    if first.case_id != second.case_id:
        raise GraphError("entities of different cases can't be merged", status=422)
    # Roots and schemata are read only under the case lock: a concurrent merge may have moved them.
    await lock_case(session, first.case_id)
    roots = await roots_of(session, [kept_id, merged_id])
    kept_root, merged_root = roots[kept_id], roots[merged_id]
    if kept_root == merged_root:
        raise GraphError("these entities are already one", status=409)
    kept = await _entity(session, kept_root, lock=True)
    other = await _entity(session, merged_root, lock=True)
    assert kept.merged_into is None
    assert other.merged_into is None
    schema = compatible(kept.schema, other.schema)
    if schema is None:
        raise GraphError(f"a {kept.schema} can't be merged with a {other.schema}", status=422)

    moved = await cluster_of(session, other.id)
    other.merged_into = kept.id
    kept.schema = schema
    log = MergeLog(
        id=new_id(),
        case_id=kept.case_id,
        kept_id=kept.id,
        merged_id=other.id,
        actor=actor,
        reason=reason,
        suggestion_id=suggestion_id,
        ts=utcnow(),
    )
    session.add(log)
    await session.flush()
    await _recompute_schema(session, kept.id)
    kept = await refresh_entity(session, kept.id)
    await _refresh_referrers(session, kept.case_id, moved)
    await audit(
        session,
        actor=actor,
        action="entity.merge",
        case_id=kept.case_id,
        subject_type="entity",
        subject_id=kept.id,
        details={"merge_id": log.id, "merged_id": other.id, "reason": reason, "schema": kept.schema},
    )
    return Merged(log=log, kept=kept)


async def undo_merge(session: AsyncSession, merge_id: str, *, actor: str = "operator") -> MergeLog:
    """Undo one merge: the merged entity stands on its own again, with exactly its own statements
    and edges, and the pair is kept apart from then on (GRAPH-004)."""
    log = await session.get(MergeLog, merge_id)
    if log is None:
        raise GraphError("merge not found", status=404)
    await lock_case(session, log.case_id)
    log = await session.get(MergeLog, merge_id, with_for_update=True, populate_existing=True)
    assert log is not None
    if log.undone_at is not None:
        raise GraphError("this merge was already undone", status=409)
    merged = await _entity(session, log.merged_id, lock=True)
    merged.merged_into = None
    log.undone_at = utcnow()
    await session.flush()
    await _recompute_schema(session, log.kept_id)
    await _recompute_schema(session, merged.id)
    await refresh_entity(session, merged.id)
    await refresh_entity(session, log.kept_id)
    await _refresh_referrers(session, log.case_id, await cluster_of(session, merged.id))
    await _keep_apart(session, log.case_id, log.kept_id, log.merged_id, "merge undone")
    await audit(
        session,
        actor=actor,
        action="entity.merge_undo",
        case_id=log.case_id,
        subject_type="entity",
        subject_id=log.kept_id,
        details={"merge_id": log.id, "merged_id": log.merged_id},
    )
    return log


async def split(
    session: AsyncSession, entity_id: str, statement_ids: list[int], *, actor: str = "operator"
) -> Entity:
    """Move the chosen statements of an entity (or of anything merged into it) to a new entity of the
    same schema. The originals are retracted and stay on record; the copies keep their provenance.
    The two are kept apart from then on. A merged entity is detached with `undo_merge` instead."""
    root = await _entity(session, await root_of(session, entity_id))
    await lock_case(session, root.case_id)
    members = await cluster_of(session, root.id)
    wanted = set(statement_ids)
    chosen = list(
        (
            await session.scalars(
                select(Statement)
                .where(
                    Statement.id.in_(wanted),
                    Statement.entity_id.in_(members),
                    Statement.retracted_at.is_(None),
                )
                .order_by(Statement.id)
            )
        ).all()
    )
    if missing := sorted(wanted - {st.id for st in chosen}):
        raise GraphError(f"not a statement of this entity: {', '.join(map(str, missing))}", status=422)
    if not chosen:
        raise GraphError("choose the statements to split off", status=422)
    remaining = await session.scalar(
        select(Statement.id)
        .where(
            Statement.entity_id.in_(members), Statement.retracted_at.is_(None), Statement.id.not_in(wanted)
        )
        .limit(1)
    )
    if remaining is None:
        raise GraphError("leave at least one statement on the entity", status=422)

    now = utcnow()
    new = Entity(
        id=f"hd-u-{new_id()}",
        case_id=root.case_id,
        schema=root.schema,
        base_schema=root.schema,
        caption="",
        fingerprint=None,
        created_at=now,
        updated_at=now,
    )
    session.add(new)
    await session.flush()
    for st in chosen:
        session.add(
            Statement(
                key=key_of(new.id, st.prop, st.value, st.origin, st.adapter, st.evidence_sha256, st.run_id),
                entity_id=new.id,
                case_id=st.case_id,
                prop=st.prop,
                prop_type=st.prop_type,
                value=st.value,
                value_norm=st.value_norm,
                lang=st.lang,
                origin=st.origin,
                adapter=st.adapter,
                run_id=st.run_id,
                evidence_sha256=st.evidence_sha256,
                confidence=st.confidence,
                observed_at=st.observed_at,
                first_seen=st.first_seen,
                last_seen=st.last_seen,
                ai_status=st.ai_status,
            )
        )
    await session.execute(update(Statement).where(Statement.id.in_(wanted)).values(retracted_at=now))
    await session.flush()
    await _fill_fingerprint(session, new)
    for donor in sorted({st.entity_id for st in chosen}):
        await _recompute_fingerprint(session, await _entity(session, donor))
    await refresh_entity(session, root.id)
    new = await refresh_entity(session, new.id)
    await _keep_apart(session, root.case_id, root.id, new.id, "split by the operator")
    await audit(
        session,
        actor=actor,
        action="entity.split",
        case_id=root.case_id,
        subject_type="entity",
        subject_id=root.id,
        details={"new_id": new.id, "statement_ids": sorted(wanted)},
    )
    return new


async def _own_props(session: AsyncSession, entity_id: str) -> dict[str, list[str]]:
    props: dict[str, list[str]] = defaultdict(list)
    rows = await session.execute(
        select(Statement.prop, Statement.value)
        .where(Statement.entity_id == entity_id, is_live())
        .order_by(Statement.id)
    )
    for prop, value in rows.all():
        props[prop].append(value)
    return props


async def _fill_fingerprint(session: AsyncSession, entity: Entity) -> None:
    """An entity created without its strong identifier (added later, or split off) gets its
    fingerprint once its statements carry one."""
    if entity.fingerprint is not None:
        return
    try:
        fp = identity.fingerprint(entity.base_schema, await _own_props(session, entity.id))
    except (NormalizationError, KeyError):
        return
    if fp is not None:
        entity.fingerprint = fp
        await session.flush()


async def _recompute_fingerprint(session: AsyncSession, entity: Entity) -> None:
    """After a split, an entity whose strong identifier moved off keeps no fingerprint for it, so
    cross-case matching doesn't flag it. A re-emit of that identifier still hashes to its ID and
    puts it back (ADR-0022)."""
    try:
        fp = identity.fingerprint(entity.base_schema, await _own_props(session, entity.id))
    except (NormalizationError, KeyError):
        return
    if fp != entity.fingerprint:
        entity.fingerprint = fp
        await session.flush()


async def _has_live(session: AsyncSession, members: list[str]) -> bool:
    return (
        await session.scalar(select(Statement.id).where(Statement.entity_id.in_(members), is_live()).limit(1))
    ) is not None


async def _norms(session: AsyncSession, members: list[str], props: Iterable[str]) -> dict[str, set[str]]:
    """Pivot forms of the cluster's live values, by property."""
    out: dict[str, set[str]] = defaultdict(set)
    rows = await session.execute(
        select(Statement.prop, Statement.value_norm).where(
            Statement.entity_id.in_(members),
            Statement.prop.in_(list(props)),
            Statement.value_norm.is_not(None),
            is_live(),
        )
    )
    for prop, norm in rows.all():
        if norm is not None:
            out[prop].add(norm)
    return out


async def _holders(
    session: AsyncSession, case_id: str, norms: dict[str, set[str]], exclude: list[str]
) -> list[tuple[str, str]]:
    """(entity, prop) of other entities in the case holding one of `norms` in the same property."""
    if not norms:
        return []
    clauses = [
        and_(Statement.prop == prop, Statement.value_norm.in_(values)) for prop, values in norms.items()
    ]
    rows = await session.execute(
        select(Statement.entity_id, Statement.prop)
        .where(Statement.case_id == case_id, Statement.entity_id.not_in(exclude), or_(*clauses), is_live())
        .distinct()
    )
    return [(eid, prop) for eid, prop in rows.all()]


async def _strong_match(session: AsyncSession, root: Entity) -> tuple[Entity, str] | None:
    """Another entity of the case that is the same thing by a strong identifier, with the reason."""
    members = await cluster_of(session, root.id)
    fps = await _fingerprints(session, members)
    candidates: dict[str, str] = {}
    if fps:
        rows = await session.scalars(
            select(Entity.id).where(
                Entity.case_id == root.case_id, Entity.fingerprint.in_(fps), Entity.id.not_in(members)
            )
        )
        for eid in rows.all():
            candidates.setdefault(eid, "same strong identifier")
    if model[root.schema].is_a("LegalEntity"):
        emails = await _norms(session, members, ["email"])
        for eid, _ in await _holders(session, root.case_id, emails, members):
            candidates.setdefault(eid, "same email")
    if not candidates:
        return None
    roots = await roots_of(session, candidates)
    by_root: dict[str, str] = {}
    for eid, reason in candidates.items():
        if roots[eid] != root.id:
            by_root.setdefault(roots[eid], reason)
    others = (
        await session.scalars(
            select(Entity).where(Entity.id.in_(by_root)).order_by(Entity.created_at, Entity.id)
        )
    ).all()
    for other in others:
        reason = by_root[other.id]
        if compatible(root.schema, other.schema) is None:
            continue
        other_members = await cluster_of(session, other.id)
        if not await _has_live(session, other_members):
            continue  # only AI proposals so far (AI-001)
        if reason == "same email":
            theirs = await _fingerprints(session, other_members)
            if fps and theirs and not fps & theirs:
                continue  # different strong identifiers: two things that share a mailbox
        if await _kept_apart(session, members, other_members):
            continue
        return other, reason
    return None


async def _suggest(session: AsyncSession, root: Entity) -> None:
    """Record weak matches of `root` as open suggestions (GRAPH-003)."""
    members = await cluster_of(session, root.id)
    mine = await _norms(session, members, _GROUP_OF)
    if not mine:
        return
    matched: dict[str, set[str]] = defaultdict(set)
    for eid, prop in await _holders(session, root.case_id, mine, members):
        matched[eid].add(_GROUP_OF[prop])
    if not matched:
        return
    roots = await roots_of(session, matched)
    groups: dict[str, set[str]] = defaultdict(set)
    for eid, found in matched.items():
        if roots[eid] != root.id:
            groups[roots[eid]] |= found
    fps = await _fingerprints(session, members)
    for other in (await session.scalars(select(Entity).where(Entity.id.in_(groups)))).all():
        rule = next((r for r in _RULES if r[0] <= groups[other.id]), None)
        if rule is None or compatible(root.schema, other.schema) is None:
            continue
        other_members = await cluster_of(session, other.id)
        theirs = await _fingerprints(session, other_members)
        if fps and theirs and not fps & theirs:
            continue
        if await _kept_apart(session, members, other_members):
            continue
        _, score, reason = rule
        first, second = _pair(root.id, other.id)
        stmt = pg_insert(MergeSuggestion).values(
            id=new_id(), case_id=root.case_id, entity_a=first, entity_b=second, reason=reason, score=score
        )
        await session.execute(
            stmt.on_conflict_do_update(
                index_elements=[MergeSuggestion.entity_a, MergeSuggestion.entity_b],
                set_={"reason": stmt.excluded.reason, "score": stmt.excluded.score, "updated_at": utcnow()},
                where=(MergeSuggestion.status == "open") & (MergeSuggestion.score < stmt.excluded.score),
            )
        )


async def resolve_entity(session: AsyncSession, entity_id: str) -> Entity:
    """Run entity resolution for an entity that just got statements: merge it with any entity of the
    case that has the same strong identifier (the older one is kept), then record weak matches as
    suggestions. Returns the root that now carries the entity. Called by `write_entity`; call it
    again when AI proposals are accepted."""
    entity = await _entity(session, entity_id)
    await lock_case(session, entity.case_id)
    await _fill_fingerprint(session, entity)
    root = await _entity(session, await root_of(session, entity_id))
    for _ in range(MAX_ROUNDS):
        match = await _strong_match(session, root)
        if match is None:
            break
        other, reason = match
        kept, gone = sorted((root, other), key=lambda e: (e.created_at, e.id))
        root = (await merge(session, kept.id, gone.id, actor=SYSTEM, reason=reason)).kept
    await _suggest(session, root)
    return await refresh_entity(session, root.id)


# Reads for the API


@dataclass(frozen=True)
class SuggestionView:
    suggestion: MergeSuggestion
    a: Entity
    b: Entity


async def list_suggestions(session: AsyncSession, case_id: str, *, limit: int = 200) -> list[SuggestionView]:
    """Open suggestions whose two entities both still stand on their own, best first."""
    rows = (
        await session.scalars(
            select(MergeSuggestion)
            .where(MergeSuggestion.case_id == case_id, MergeSuggestion.status == "open")
            .order_by(MergeSuggestion.score.desc(), MergeSuggestion.created_at, MergeSuggestion.id)
        )
    ).all()
    ids = {i for s in rows for i in (s.entity_a, s.entity_b)}
    entities = {e.id: e for e in (await session.scalars(select(Entity).where(Entity.id.in_(ids)))).all()}
    out: list[SuggestionView] = []
    for s in rows:
        a, b = entities.get(s.entity_a), entities.get(s.entity_b)
        if a is None or b is None or a.merged_into is not None or b.merged_into is not None:
            continue
        out.append(SuggestionView(s, a, b))
        if len(out) >= limit:
            break
    return out


async def decide_suggestion(
    session: AsyncSession, case_id: str, suggestion_id: str, *, accept: bool, actor: str = "operator"
) -> MergeSuggestion:
    """Accept (merge the two, keeping the older) or reject (keep them apart) an open suggestion.
    Accepting a pair that is already one (merged some other way) just closes the suggestion."""
    found = await session.get(MergeSuggestion, suggestion_id)
    if found is None or found.case_id != case_id:
        raise GraphError("suggestion not found", status=404)
    await lock_case(session, case_id)
    suggestion = await session.get(
        MergeSuggestion, suggestion_id, with_for_update=True, populate_existing=True
    )
    assert suggestion is not None
    if suggestion.status != "open":
        raise GraphError(f"this suggestion was already {suggestion.status}", status=409)
    roots = await roots_of(session, [suggestion.entity_a, suggestion.entity_b])
    if not accept and roots[suggestion.entity_a] == roots[suggestion.entity_b]:
        raise GraphError("these entities were merged already; undo that merge to keep them apart", status=409)
    if accept and roots[suggestion.entity_a] != roots[suggestion.entity_b]:
        a, b = await _entity(session, suggestion.entity_a), await _entity(session, suggestion.entity_b)
        kept, gone = sorted((a, b), key=lambda e: (e.created_at, e.id))
        await merge(
            session,
            kept.id,
            gone.id,
            actor=actor,
            reason=f"suggestion: {suggestion.reason}",
            suggestion_id=suggestion.id,
        )
    suggestion.status = "accepted" if accept else "rejected"
    suggestion.updated_at = utcnow()
    await session.flush()
    if not accept:
        await audit(
            session,
            actor=actor,
            action="entity.keep_apart",
            case_id=case_id,
            subject_type="entity",
            subject_id=suggestion.entity_a,
            details={"suggestion_id": suggestion.id, "other_id": suggestion.entity_b},
        )
    return suggestion


async def merges_of(session: AsyncSession, entity_id: str) -> list[tuple[MergeLog, Entity]]:
    """Every merge into the entity or into anything merged into it, undone ones included, newest
    first, with the merged entity."""
    members = await cluster_of(session, entity_id)
    rows = (
        await session.execute(
            select(MergeLog, Entity)
            .join(Entity, Entity.id == MergeLog.merged_id)
            .where(or_(MergeLog.kept_id.in_(members), MergeLog.merged_id == entity_id))
            .order_by(MergeLog.ts.desc(), MergeLog.id.desc())
        )
    ).all()
    return [(log, entity) for log, entity in rows]
