"""Fused results in the graph: "add to graph" (MV-009, GRAPH-001, M2.13).

Reverse-search hits stay in `jobs.run_result` (03 §5); the operator promotes a fused group, and each
page in it becomes an `HdWebResult` keyed by its canonical URL. Every hit of that page is written
with its own engine run as provenance (and the results page it was parsed from as evidence), so the
entity shows which engines found it and from which frame's search. A thumbnail pHash cites the
`media_thumbs` copy it was computed from. The operator is the audit actor.

Promoting again only moves `last_seen`; a page captured with `capture_page` lands on the same entity.
"""

from __future__ import annotations

from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from typing import Any

from pydantic import ValidationError
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.registry import Registry
from heimdall.fusion.fuse import HIT_KIND, THUMBS_ADAPTER, FusedGroup, Thumb, domain_of
from heimdall.fusion.hits import RevImgHit
from heimdall.graph import identity
from heimdall.graph.models import Entity
from heimdall.graph.service import Source, WriteResult, default_confidence, write_entity
from heimdall.jobs.models import AdapterRun, RunResult
from heimdall.jobs.thumbs import case_thumbnails

SCHEMA = "HdWebResult"


@dataclass(frozen=True)
class StoredHit:
    hit: RevImgHit
    run_id: str
    adapter: str


async def job_hits(session: AsyncSession, job_id: str) -> list[StoredHit]:
    """Every engine's hits in the job, with the run that found each."""
    rows = (
        await session.execute(
            select(RunResult.payload, AdapterRun.id, AdapterRun.adapter)
            .join(AdapterRun, AdapterRun.id == RunResult.run_id)
            .where(AdapterRun.job_id == job_id, RunResult.kind == HIT_KIND)
            .order_by(RunResult.id)
        )
    ).all()
    out: list[StoredHit] = []
    for payload, run_id, adapter in rows:
        try:
            out.append(StoredHit(RevImgHit.model_validate(payload), run_id, adapter))
        except ValidationError:
            continue  # a hit stored by an older engine version that no longer validates
    return out


async def thumbnails(session: AsyncSession, case_id: str, hits: Iterable[RevImgHit]) -> dict[str, Thumb]:
    """The case's copies of these hits' thumbnails (media_thumbs captures), newest first per URL."""
    found = await case_thumbnails(session, case_id, {str(h.thumb_url) for h in hits if h.thumb_url})
    return {url: Thumb(sha256=t.item.sha256, phash=t.item.phash, run_id=t.run_id) for url, t in found.items()}


def web_result_id(case_id: str, url: str) -> str:
    return identity.entity_id(case_id, SCHEMA, {"canonicalUrl": url})


async def mark_in_graph(session: AsyncSession, case_id: str, groups: Sequence[FusedGroup]) -> None:
    """Fill each group's `entity_ids` with the web results of its pages already in the graph."""
    ids = {url: web_result_id(case_id, url) for g in groups for url in g.urls}
    if not ids:
        return
    existing = set(
        (
            await session.scalars(
                select(Entity.id).where(Entity.id.in_(set(ids.values())), Entity.case_id == case_id)
            )
        ).all()
    )
    for g in groups:
        g.entity_ids = [ids[url] for url in g.urls if ids[url] in existing]


async def add_group(
    session: AsyncSession,
    *,
    case_id: str,
    group: FusedGroup,
    hits: Sequence[StoredHit],
    thumbs: dict[str, Thumb],
    registry: Registry,
    actor: str = "operator",
) -> list[WriteResult]:
    """Write one `HdWebResult` per page of `group`, with every hit of that page as provenance.
    Returns one result per page, in the group's order (best page first)."""
    live = await _live_evidence(session, case_id, hits)
    written: list[WriteResult] = []
    for url in group.urls:
        writes: list[WriteResult] = []
        page_hits = [h for h in hits if h.hit.canonical_url == url]
        for stored in page_hits:
            hit = stored.hit
            evidence = hit.extra.get("evidence_sha256")
            reg = registry.get(stored.adapter)
            props: dict[str, Any] = {
                "canonicalUrl": url,
                "url": str(hit.page_url),
                "title": hit.page_title or [],
                "domain": domain_of(str(hit.page_url)) or [],
                "engines": hit.engine,
                "firstSeen": hit.first_seen.isoformat() if hit.first_seen else [],
            }
            source = Source(
                origin="adapter",
                actor=actor,
                adapter=stored.adapter,
                run_id=stored.run_id,
                evidence_sha256=evidence if evidence in live else None,
                confidence=default_confidence(reg.adapter.meta.kind if reg else ""),
            )
            writes.append(
                await write_entity(session, case_id=case_id, schema=SCHEMA, props=props, source=source)
            )
        for thumb_url in dict.fromkeys(str(h.hit.thumb_url) for h in page_hits if h.hit.thumb_url):
            thumb = thumbs.get(thumb_url)
            if thumb is None or not thumb.phash:
                continue
            source = Source(
                origin="adapter",
                actor=actor,
                adapter=THUMBS_ADAPTER,
                run_id=thumb.run_id,
                evidence_sha256=thumb.sha256,
            )
            writes.append(
                await write_entity(
                    session,
                    case_id=case_id,
                    schema=SCHEMA,
                    props={"canonicalUrl": url, "thumbnailPhash": thumb.phash},
                    source=source,
                )
            )
        if writes:
            written.append(
                WriteResult(
                    entity=writes[-1].entity,
                    created=any(w.created for w in writes),
                    new_statements=sum(w.new_statements for w in writes),
                )
            )
    return written


async def _live_evidence(session: AsyncSession, case_id: str, hits: Sequence[StoredHit]) -> set[str]:
    """The results-page captures the hits name that are still live evidence of the case: a statement
    can only cite those, and a tombstoned capture leaves the hit without evidence, not unwritable."""
    named = {e for h in hits if isinstance(e := h.hit.extra.get("evidence_sha256"), str)}
    if not named:
        return set()
    rows = await session.scalars(
        text(
            "SELECT sha256 FROM evidence.item "
            "WHERE case_id = :case AND sha256 = ANY(:shas) AND deleted_at IS NULL"
        ),
        {"case": case_id, "shas": sorted(named)},
    )
    return set(rows.all())
